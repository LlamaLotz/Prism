//! Notebook multi-speaker podcast audio generation with Chatterbox-Nano
//! (110M ONNX, quantized) running on Prism's shared `ort` ONNX Runtime.
//!
//! The four-graph ONNX package (text embeddings, reference speech encoder,
//! autoregressive speech-token model, conditional decoder/vocoder) can be
//! bundled as read-only resources under `resources/models/chatterbox-nano` or
//! downloaded on demand into the writable `<app_cache>/tts/chatterbox-nano/`
//! cache in unbundled development builds. Preview samples always live in the
//! writable cache, never in a read-only app bundle.
//!
//! Chatterbox clones whichever voice it is given, so every voice profile needs a
//! recording of a real person. Those clips are compiled into the app.
//! Multi-speaker scripts are parsed from the structured artifact body or from
//! legacy `Speaker: ...` transcripts.
use ndarray::{Array2, Array4, ArrayD, Axis};
use ort::{DynValue, GraphOptimizationLevel, Session, SessionInputs, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::{Emitter, Manager};
use tokenizers::Tokenizer;

use super::*;

pub const MODEL_ID: &str = "chatterbox-nano-110m-onnx";
pub const SAMPLE_RATE: u32 = 24_000;
const MODEL_SUBDIR: &str = "tts/chatterbox-nano";
const START_SPEECH_TOKEN: i64 = 6561;
const STOP_SPEECH_TOKEN: i64 = 6562;
const SILENCE_TOKEN: i64 = 4299;
/// GPT-2 `<|endoftext|>` id. `embed_tokens` splits off the last two ids and
/// routes them through the speech embedding table, remapping `50256` to
/// [`START_SPEECH_TOKEN`]; every text token must therefore precede these two
/// trailing prompt ids.
const TEXT_EOS_TOKEN: i64 = 50256;
const MAX_TEXT_TOKENS: usize = 512;
const KV_LAYERS: usize = 12;
const KV_HEADS: usize = 12;
const KV_DIM: usize = 64;
/// The model speaks at 190–235 words a minute, too fast to follow for a whole
/// episode. Encoding slows it to a conversational pace without changing pitch.
const EPISODE_TEMPO: f64 = 0.85;
const DEFAULT_PAUSE_MS: u32 = 220;
const MIN_PAUSE_MS: u32 = 150;
const MAX_PAUSE_MS: u32 = 350;

const REPO_REVISION: &str = "dd54e272a5706eebebcd781d69cfb47463441218";
const REPO_BASE: &str = "https://huggingface.co/Masterx/chatterbox-nano-ONNX/resolve/";

struct ModelFileSpec {
    local: &'static str,
    remote: &'static str,
    size: u64,
}

/// Quantized Chatterbox-Nano ONNX files. The `q4` language model keeps its KV
/// cache in FP32, which maps directly to `ort`'s f32 tensors on CPU.
const MODEL_FILES: [ModelFileSpec; 10] = [
    ModelFileSpec { local: "embed_tokens_q4.onnx", remote: "onnx/embed_tokens_q4.onnx", size: 3_197 },
    ModelFileSpec { local: "embed_tokens_q4.onnx_data", remote: "onnx/embed_tokens_q4.onnx_data", size: 27_964_788 },
    ModelFileSpec { local: "speech_encoder_q4.onnx", remote: "onnx/speech_encoder_q4.onnx", size: 1_105_930 },
    ModelFileSpec { local: "speech_encoder_q4.onnx_data", remote: "onnx/speech_encoder_q4.onnx_data", size: 130_857_924 },
    ModelFileSpec { local: "language_model_q4.onnx", remote: "onnx/language_model_q4.onnx", size: 108_402 },
    ModelFileSpec { local: "language_model_q4.onnx_data", remote: "onnx/language_model_q4.onnx_data", size: 83_330_000 },
    ModelFileSpec { local: "conditional_decoder_q4f16.onnx", remote: "onnx/conditional_decoder_q4f16.onnx", size: 2_394_210 },
    ModelFileSpec { local: "conditional_decoder_q4f16.onnx_data", remote: "onnx/conditional_decoder_q4f16.onnx_data", size: 162_996_136 },
    ModelFileSpec { local: "tokenizer.json", remote: "tokenizer.json", size: 3_562_272 },
    ModelFileSpec { local: "tokenizer_config.json", remote: "tokenizer_config.json", size: 414 },
];

/// A voice profile and the recording Chatterbox-Nano clones for it.
///
/// The clip must be clean human speech of 5–10 seconds. The model imitates
/// anything it is given: a synthetic tone here produces babble, not a voice.
/// Sources and licences are listed in `THIRD-PARTY-NOTICES.md`.
#[derive(Clone, Copy)]
pub(crate) struct VoiceSpec {
    id: &'static str,
    name: &'static str,
    role: &'static str,
    clip: &'static [u8],
    seed: u64,
}

impl std::fmt::Debug for VoiceSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("VoiceSpec").field(&self.id).finish()
    }
}

macro_rules! voice_clip {
    ($id:literal) => {
        include_bytes!(concat!("../../resources/voices/", $id, ".wav"))
    };
}

const VOICE_SPECS: [VoiceSpec; 6] = [
    VoiceSpec { id: "narrator-us", name: "Alex Host", role: "host", clip: voice_clip!("narrator-us"), seed: 0x11a1 },
    VoiceSpec { id: "cohost-warm", name: "Maya Co-Host", role: "guest", clip: voice_clip!("cohost-warm"), seed: 0x22b2 },
    VoiceSpec { id: "analyst-uk", name: "Devon Analyst", role: "guest", clip: voice_clip!("analyst-uk"), seed: 0x33c3 },
    VoiceSpec { id: "educator-clear", name: "Priya Educator", role: "narrator", clip: voice_clip!("educator-clear"), seed: 0x44d4 },
    VoiceSpec { id: "researcher-calm", name: "Dr. Morgan Researcher", role: "guest", clip: voice_clip!("researcher-calm"), seed: 0x55e5 },
    VoiceSpec { id: "storyteller-lively", name: "Jordan Storyteller", role: "guest", clip: voice_clip!("storyteller-lively"), seed: 0x66f6 },
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastVoiceStatus {
    pub id: String,
    pub name: String,
    pub role: String,
    pub sample_available: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastTtsStatus {
    pub state: String,
    pub model: String,
    pub voices: Vec<PodcastVoiceStatus>,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudyPreviewVoiceRequest {
    pub voice_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeakerMapping {
    pub speaker_id: String,
    pub voice_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudyGeneratePodcastAudioRequest {
    pub vault_path: String,
    pub artifact_id: String,
    #[serde(default)]
    pub speakers: Vec<SpeakerMapping>,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastAudioResult {
    pub artifact_id: String,
    pub audio_path: String,
    pub duration_sec: f64,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptSpeaker {
    pub id: String,
    pub name: String,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptSegment {
    pub speaker_id: String,
    pub text: String,
    pub pause_ms: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PodcastScript {
    pub speakers: Vec<ScriptSpeaker>,
    pub segments: Vec<ScriptSegment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModelPaths {
    weights_dir: PathBuf,
    cache_dir: PathBuf,
}

static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
static MODEL_LOCK: Mutex<()> = Mutex::new(());
static ENGINE_CACHE: OnceLock<Mutex<Option<(ModelPaths, Arc<ChatterboxEngine>)>>> =
    OnceLock::new();
static ENGINE_USES: AtomicUsize = AtomicUsize::new(0);
const ENGINE_IDLE: Duration = Duration::from_secs(60);

/// Set by the ignored real-model test after initializing `ort` from the staged
/// `src-tauri/onnxruntime/` library, whose path differs from a test binary's
/// executable directory. Production builds always validate the app-local DLL.
#[cfg(all(test, target_os = "windows"))]
static TEST_RUNTIME_READY: AtomicBool = AtomicBool::new(false);

struct DownloadFlag;
impl Drop for DownloadFlag {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

pub fn builtin_voice_ids() -> Vec<&'static str> {
    VOICE_SPECS.iter().map(|voice| voice.id).collect()
}

fn voice_spec(voice_id: &str) -> Option<VoiceSpec> {
    VOICE_SPECS.iter().find(|voice| voice.id == voice_id).copied()
}

/// Writable cache directory for fallback model downloads and preview samples. Bundled model weights may live in a read-only directory.
pub fn cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("PRISM_CHATTERBOX_MODEL_DIR") {
        return Ok(PathBuf::from(dir));
    }
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?
        .join(MODEL_SUBDIR))
}

/// Candidate read-only locations for bundled Chatterbox-Nano model weights.
fn bundled_weights_candidates(app: &tauri::AppHandle) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("PRISM_CHATTERBOX_DIR") {
        if !dir.is_empty() {
            candidates.push(PathBuf::from(dir));
        }
    }
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("resources/models/chatterbox-nano"));
        candidates.push(resource_dir.join("models/chatterbox-nano"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("resources/models/chatterbox-nano"));
        }
    }
    candidates
}

fn choose_ready_weights_dir(
    candidates: &[PathBuf],
    cache_dir: &Path,
    ready: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|candidate| ready(candidate))
        .cloned()
        .or_else(|| ready(cache_dir).then(|| cache_dir.to_path_buf()))
}

/// First complete weights directory: bundled candidates take priority over the
/// writable cache fallback.
fn resolve_ready_weights_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    let candidates = bundled_weights_candidates(app);
    match cache_dir(app) {
        Ok(cache) => choose_ready_weights_dir(&candidates, &cache, model_ready),
        Err(_) => candidates
            .into_iter()
            .find(|candidate| model_ready(candidate)),
    }
}

fn total_model_bytes() -> u64 {
    MODEL_FILES.iter().map(|spec| spec.size).sum()
}

fn file_has_expected_size(path: &Path, size: u64) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.len() == size)
        .unwrap_or(false)
}

fn model_ready(dir: &Path) -> bool {
    MODEL_FILES
        .iter()
        .all(|spec| file_has_expected_size(&dir.join(spec.local), spec.size))
}

fn preview_path(dir: &Path, voice_id: &str) -> PathBuf {
    // `previews/` holds samples made from the synthetic voices of older builds.
    dir.join("previews-v2").join(format!("{voice_id}.wav"))
}

fn emit_tts_progress(
    app: &tauri::AppHandle,
    state: &str,
    downloaded_bytes: u64,
    total_bytes: u64,
    file_index: usize,
    message: impl Into<String>,
) {
    let _ = app.emit(
        "podcast-tts-progress",
        json!({
            "state": state,
            "downloadedBytes": downloaded_bytes,
            "totalBytes": total_bytes,
            "fileIndex": file_index,
            "totalFiles": MODEL_FILES.len(),
            "message": message.into(),
        }),
    );
}

fn download_model_file(
    url: &str,
    destination: &Path,
    expected_size: u64,
    mut on_progress: impl FnMut(u64),
) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| "STORAGE_ERROR: model directory missing".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(1_800))
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Prism/1.0 (Chatterbox-Nano model downloader)")
        .build()
        .map_err(|e| format!("NETWORK_ERROR: {e}"))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|e| format!("NETWORK_ERROR: Chatterbox-Nano download failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "NETWORK_ERROR: Chatterbox-Nano download returned HTTP {}",
            response.status()
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let mut total = 0u64;
    let mut reported = 0u64;
    let progress_step = 256 * 1024;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        use std::io::Read;
        let read = response
            .read(&mut buffer)
            .map_err(|e| format!("NETWORK_ERROR: Chatterbox-Nano download interrupted: {e}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > expected_size.saturating_add(16 * 1024) {
            return Err("NETWORK_ERROR: Chatterbox-Nano download exceeded expected size".into());
        }
        temp.write_all(&buffer[..read])
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        if total.saturating_sub(reported) >= progress_step {
            reported = total;
            on_progress(total);
        }
    }
    temp.flush().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    if total != expected_size {
        return Err(format!(
            "STORAGE_ERROR: Chatterbox-Nano file size mismatch: expected {expected_size}, got {total}"
        ));
    }
    if std::fs::symlink_metadata(destination).is_ok() {
        let _ = std::fs::remove_file(destination);
    }
    temp.persist(destination)
        .map_err(|e| format!("STORAGE_ERROR: {}", e.error))?;
    on_progress(total);
    Ok(())
}

fn prepare_model_paths(cache_dir: &Path, weights_dir: PathBuf) -> Result<ModelPaths, String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    Ok(ModelPaths {
        weights_dir,
        cache_dir: cache_dir.to_path_buf(),
    })
}

/// Ensures weights and writable cache artifacts are ready.
///
/// Bundled read-only weights are preferred and require zero network calls;
/// unbundled development builds download missing files into the writable
/// cache while emitting `podcast-tts-progress`.
fn ensure_model(app: &tauri::AppHandle) -> Result<ModelPaths, String> {
    let cache_dir = cache_dir(app)?;
    if let Some(weights_dir) = resolve_ready_weights_dir(app) {
        return prepare_model_paths(&cache_dir, weights_dir);
    }
    std::fs::create_dir_all(&cache_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let _lock = MODEL_LOCK
        .lock()
        .map_err(|_| "STORAGE_ERROR: model lock poisoned".to_string())?;
    if let Some(weights_dir) = resolve_ready_weights_dir(app) {
        return Ok(ModelPaths {
            weights_dir,
            cache_dir,
        });
    }
    DOWNLOADING.store(true, Ordering::SeqCst);
    let _flag = DownloadFlag;
    if let Ok(mut error) = LAST_ERROR.lock() {
        *error = None;
    }
    let total_bytes = total_model_bytes();
    let total_files = MODEL_FILES.len();
    let mut completed_bytes = 0u64;
    for (index, spec) in MODEL_FILES.iter().enumerate() {
        let destination = cache_dir.join(spec.local);
        if file_has_expected_size(&destination, spec.size) {
            completed_bytes = completed_bytes.saturating_add(spec.size).min(total_bytes);
            continue;
        }
        let message = format!(
            "Downloading Chatterbox-Nano voice model ({}/{})…",
            index + 1,
            total_files
        );
        emit_tts_progress(
            app,
            "downloading",
            completed_bytes,
            total_bytes,
            index + 1,
            message.clone(),
        );
        let base_bytes = completed_bytes;
        let result = download_model_file(
            &format!("{REPO_BASE}{REPO_REVISION}/{}", spec.remote),
            &destination,
            spec.size,
            |file_bytes| {
                emit_tts_progress(
                    app,
                    "downloading",
                    base_bytes.saturating_add(file_bytes).min(total_bytes),
                    total_bytes,
                    index + 1,
                    message.clone(),
                );
            },
        );
        if let Err(error) = result {
            if let Ok(mut slot) = LAST_ERROR.lock() {
                *slot = Some(error.clone());
            }
            emit_tts_progress(app, "error", base_bytes, total_bytes, index + 1, error.clone());
            return Err(error);
        }
        completed_bytes = completed_bytes.saturating_add(spec.size).min(total_bytes);
        emit_tts_progress(
            app,
            "downloading",
            completed_bytes,
            total_bytes,
            index + 1,
            message,
        );
    }
    if !model_ready(&cache_dir) {
        let error = "STORAGE_ERROR: Chatterbox-Nano files failed verification after download"
            .to_string();
        if let Ok(mut slot) = LAST_ERROR.lock() {
            *slot = Some(error.clone());
        }
        emit_tts_progress(
            app,
            "error",
            completed_bytes,
            total_bytes,
            total_files,
            error.clone(),
        );
        return Err(error);
    }
    if let Ok(mut slot) = LAST_ERROR.lock() {
        *slot = None;
    }
    emit_tts_progress(
        app,
        "ready",
        total_bytes,
        total_bytes,
        total_files,
        "Chatterbox-Nano voice model is ready.",
    );
    Ok(ModelPaths {
        weights_dir: cache_dir.clone(),
        cache_dir,
    })
}

fn voice_statuses(state: &str) -> Vec<PodcastVoiceStatus> {
    let available = state != "error";
    VOICE_SPECS
        .iter()
        .map(|voice| PodcastVoiceStatus {
            id: voice.id.to_string(),
            name: voice.name.to_string(),
            role: voice.role.to_string(),
            sample_available: available,
        })
        .collect()
}

fn status_inner(app: &tauri::AppHandle) -> Result<PodcastTtsStatus, String> {
    let last_error = LAST_ERROR
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    let (state, message) = if DOWNLOADING.load(Ordering::SeqCst) {
        (
            "downloading",
            "Downloading Chatterbox-Nano ONNX model…".to_string(),
        )
    } else if resolve_ready_weights_dir(app).is_some() {
        ("ready", "Podcast TTS is ready.".to_string())
    } else if let Some(error) = last_error {
        ("error", error)
    } else {
        (
            "missing",
            "Chatterbox-Nano is not downloaded yet. It downloads automatically on first podcast synthesis or voice preview."
                .to_string(),
        )
    };
    Ok(PodcastTtsStatus {
        state: state.to_string(),
        model: MODEL_ID.to_string(),
        voices: voice_statuses(state),
        message,
    })
}

#[tauri::command]
pub async fn get_podcast_tts_status(
    app: tauri::AppHandle,
) -> Result<PodcastTtsStatus, String> {
    crate::offload::read(move || get_podcast_tts_status_blocking(app)).await
}

fn get_podcast_tts_status_blocking(
    app: tauri::AppHandle,
) -> Result<PodcastTtsStatus, String> {
    status_inner(&app)
}

/// Parses the deterministic speaker prefix format used by legacy transcripts.
fn parse_legacy_transcript(transcript: &str) -> PodcastScript {
    let mut segments: Vec<ScriptSegment> = Vec::new();
    let mut speakers: Vec<ScriptSpeaker> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current: Option<String> = None;
    let mut buffer = String::new();
    let flush = |current: &Option<String>,
                 buffer: &mut String,
                 segments: &mut Vec<ScriptSegment>| {
        let text = buffer.split_whitespace().collect::<Vec<_>>().join(" ");
        buffer.clear();
        if let (Some(speaker), false) = (current, text.is_empty()) {
            segments.push(ScriptSegment {
                speaker_id: speaker.clone(),
                text,
                pause_ms: None,
            });
        }
    };
    for raw_line in transcript.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let speaker = line
            .split_once(':')
            .and_then(|(label, rest)| {
                let label = label.trim();
                let valid_label = !label.is_empty()
                    && label.len() <= 40
                    && label
                        .chars()
                        .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.' | '\''))
                    && !label.eq_ignore_ascii_case("http")
                    && !label.eq_ignore_ascii_case("https");
                valid_label.then_some((label.to_string(), rest.trim()))
            });
        if let Some((label, rest)) = speaker {
            flush(&current, &mut buffer, &mut segments);
            if seen.insert(label.clone()) {
                let role = if speakers.is_empty() { "host" } else { "guest" };
                speakers.push(ScriptSpeaker {
                    id: label.clone(),
                    name: label.clone(),
                    role: role.to_string(),
                });
            }
            current = Some(label);
            if !rest.is_empty() {
                buffer.push_str(rest);
            }
        } else if current.is_some() {
            if !buffer.is_empty() {
                buffer.push(' ');
            }
            buffer.push_str(line);
        } else {
            // Text before any explicit speaker label belongs to the default host.
            if seen.insert("Host".to_string()) {
                speakers.push(ScriptSpeaker {
                    id: "Host".into(),
                    name: "Host".into(),
                    role: "host".into(),
                });
            }
            current = Some("Host".into());
            buffer.push_str(line);
        }
    }
    flush(&current, &mut buffer, &mut segments);
    if segments.is_empty() {
        let text = transcript.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            speakers.push(ScriptSpeaker {
                id: "Host".into(),
                name: "Host".into(),
                role: "host".into(),
            });
            segments.push(ScriptSegment {
                speaker_id: "Host".into(),
                text,
                pause_ms: None,
            });
        }
    }
    PodcastScript { speakers, segments }
}

/// Parses either the structured `segments`/`speakers` schema or a legacy
/// transcript with `Speaker: text` lines.
pub fn parse_podcast_script(body: &JsonValue) -> Result<PodcastScript, String> {
    let structured = body
        .get("segments")
        .and_then(|value| value.as_array())
        .map(|segments| !segments.is_empty())
        .unwrap_or(false);
    if !structured {
        let transcript = body
            .get("transcript")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| "INVALID_INPUT: Podcast artifact has no transcript or segments".to_string())?;
        let script = parse_legacy_transcript(transcript);
        if script.segments.is_empty() {
            return Err("INVALID_INPUT: Podcast transcript is empty".into());
        }
        return Ok(script);
    }
    let mut speakers: Vec<ScriptSpeaker> = Vec::new();
    let mut by_id: HashSet<String> = HashSet::new();
    if let Some(list) = body.get("speakers").and_then(|value| value.as_array()) {
        for item in list {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "INVALID_INPUT: Podcast speaker is missing an id".to_string())?;
            if !by_id.insert(id.to_string()) {
                return Err(format!("INVALID_INPUT: Duplicate podcast speaker id '{id}'"));
            }
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            let role = item
                .get("role")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|role| !role.is_empty())
                .unwrap_or("guest");
            speakers.push(ScriptSpeaker {
                id: id.to_string(),
                name: name.to_string(),
                role: role.to_string(),
            });
        }
    }
    let mut segments = Vec::new();
    if let Some(list) = body.get("segments").and_then(|value| value.as_array()) {
        for item in list {
            let speaker_id = item
                .get("speakerId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "INVALID_INPUT: Podcast segment is missing speakerId".to_string())?
                .to_string();
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| "INVALID_INPUT: Podcast segment is missing text".to_string())?
                .to_string();
            let pause_ms = item
                .get("pauseMs")
                .and_then(|v| v.as_u64())
                .map(|ms| ms.min(u32::MAX as u64) as u32);
            if !by_id.contains(&speaker_id) {
                by_id.insert(speaker_id.clone());
                speakers.push(ScriptSpeaker {
                    id: speaker_id.clone(),
                    name: speaker_id.clone(),
                    role: if speakers.is_empty() { "host" } else { "guest" }.to_string(),
                });
            }
            segments.push(ScriptSegment {
                speaker_id,
                text,
                pause_ms,
            });
        }
    }
    if segments.is_empty() {
        return Err("INVALID_INPUT: Podcast artifact has no synthesizable segments".into());
    }
    Ok(PodcastScript { speakers, segments })
}

/// Resolves every script speaker to a built-in voice profile, rejecting
/// duplicate mappings and unknown voice IDs.
pub(crate) fn resolve_speaker_voices(
    script: &PodcastScript,
    mappings: &[SpeakerMapping],
) -> Result<HashMap<String, VoiceSpec>, String> {
    if mappings.is_empty() {
        return Err("INVALID_INPUT: Provide at least one speaker voice mapping".into());
    }
    let mut by_speaker: HashMap<String, VoiceSpec> = HashMap::new();
    for mapping in mappings {
        let speaker_id = mapping.speaker_id.trim();
        if speaker_id.is_empty() {
            return Err("INVALID_INPUT: Speaker mapping is missing speakerId".into());
        }
        if by_speaker.contains_key(speaker_id) {
            return Err(format!(
                "INVALID_INPUT: Duplicate voice mapping for speaker '{speaker_id}'"
            ));
        }
        let voice = voice_spec(&mapping.voice_id).ok_or_else(|| {
            format!(
                "INVALID_INPUT: Unknown podcast voice profile '{}'",
                mapping.voice_id
            )
        })?;
        by_speaker.insert(speaker_id.to_string(), voice);
    }
    let find_voice = |speaker_id: &str, speaker_name: Option<&str>| -> Option<VoiceSpec> {
        by_speaker
            .get(speaker_id)
            .copied()
            .or_else(|| {
                speaker_name.and_then(|name| by_speaker.get(name).copied())
            })
            .or_else(|| {
                by_speaker
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(speaker_id))
                    .map(|(_, voice)| *voice)
            })
            .or_else(|| {
                speaker_name.and_then(|name| {
                    by_speaker
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(name))
                        .map(|(_, voice)| *voice)
                })
            })
    };
    let mut resolved: HashMap<String, VoiceSpec> = HashMap::new();
    for speaker in &script.speakers {
        let voice = find_voice(&speaker.id, Some(&speaker.name)).ok_or_else(|| {
            format!(
                "INVALID_INPUT: Missing voice mapping for speaker '{}' ({})",
                speaker.id, speaker.name
            )
        })?;
        resolved.insert(speaker.id.clone(), voice);
    }
    for segment in &script.segments {
        if resolved.contains_key(&segment.speaker_id) {
            continue;
        }
        let voice = find_voice(&segment.speaker_id, None).ok_or_else(|| {
            format!(
                "INVALID_INPUT: Missing voice mapping for speaker '{}'",
                segment.speaker_id
            )
        })?;
        resolved.insert(segment.speaker_id.clone(), voice);
    }
    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Audio helpers: WAV, stitching, loudness normalization, MP3 encoding.
// ---------------------------------------------------------------------------

/// Encodes mono f32 samples as a standard 16-bit PCM RIFF/WAVE file.
pub fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate.saturating_mul(2)).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &sample in samples {
        let pcm = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

/// Decodes a 16-bit PCM WAV file into mono f32 samples, resampled linearly to
/// `target_rate`. Accepts stereo files by averaging channels.
pub fn decode_wav_mono(bytes: &[u8], target_rate: u32) -> Result<Vec<f32>, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Invalid WAV header".into());
    }
    let mut channels = 1u16;
    let mut rate = target_rate;
    let mut bits = 16u16;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body_start = offset + 8;
        let body_end = body_start.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " if body_end >= body_start + 16 => {
                channels = u16::from_le_bytes([bytes[body_start + 2], bytes[body_start + 3]]);
                rate = u32::from_le_bytes(bytes[body_start + 4..body_start + 8].try_into().unwrap());
                bits = u16::from_le_bytes([bytes[body_start + 14], bytes[body_start + 15]]);
            }
            b"data" => {
                data = Some(&bytes[body_start..body_end]);
                break;
            }
            _ => {}
        }
        offset = body_end + (size & 1);
    }
    let data = data.ok_or("WAV data chunk missing")?;
    if bits != 16 || channels == 0 {
        return Err(format!("Unsupported WAV format (bits={bits}, channels={channels})"));
    }
    let frame_bytes = 2usize * channels as usize;
    let mut mono = Vec::with_capacity(data.len() / frame_bytes.max(1));
    for frame in data.chunks_exact(frame_bytes) {
        let mut sum = 0f32;
        for channel in 0..channels as usize {
            let sample = i16::from_le_bytes([frame[channel * 2], frame[channel * 2 + 1]]) as f32
                / 32768.0;
            sum += sample;
        }
        mono.push(sum / channels as f32);
    }
    if rate == target_rate || mono.is_empty() {
        return Ok(mono);
    }
    let ratio = target_rate as f64 / rate.max(1) as f64;
    let out_len = ((mono.len() as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as f64 / ratio;
        let left = position.floor() as usize;
        let fraction = (position - left as f64) as f32;
        let a = mono.get(left).copied().unwrap_or(0.0);
        let b = mono.get(left + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * fraction);
    }
    Ok(out)
}

/// Stitches synthesized segments with silence pauses (150–350 ms, clamped).
pub fn stitch_segments(
    segments: &[Vec<f32>],
    pauses_ms: &[u32],
    sample_rate: u32,
) -> Vec<f32> {
    let total_audio: usize = segments.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total_audio + segments.len() * 1024);
    for (index, segment) in segments.iter().enumerate() {
        out.extend_from_slice(segment);
        if index + 1 < segments.len() {
            let pause = pauses_ms
                .get(index)
                .copied()
                .unwrap_or(DEFAULT_PAUSE_MS)
                .clamp(MIN_PAUSE_MS, MAX_PAUSE_MS);
            let frames = (pause as u64 * sample_rate as u64 / 1000) as usize;
            out.extend(std::iter::repeat(0.0f32).take(frames));
        }
    }
    out
}

/// Removes DC offset and normalizes RMS to `target_rms_db` (default -16 dBFS
/// equivalent for speech), then applies a peak limiter.
pub fn normalize_loudness(samples: &mut [f32], target_rms_db: f32, peak_limit: f32) {
    if samples.is_empty() {
        return;
    }
    let mean = samples.iter().copied().sum::<f32>() / samples.len() as f32;
    for sample in samples.iter_mut() {
        *sample -= mean;
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    if rms < 1e-5 {
        return;
    }
    let target = 10f32.powf(target_rms_db / 20.0);
    let gain = (target / rms).clamp(0.0, 32.0);
    for sample in samples.iter_mut() {
        *sample *= gain;
    }
    let peak = samples
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    if peak > peak_limit && peak > 0.0 {
        let scale = peak_limit / peak;
        for sample in samples.iter_mut() {
            *sample *= scale;
        }
    }
}

pub fn looks_like_mp3(bytes: &[u8]) -> bool {
    bytes.len() >= 3
        && (bytes.starts_with(b"ID3") || (bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0))
}

fn find_ffmpeg(app: &tauri::AppHandle) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PRISM_FFMPEG") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for name in ["ffmpeg.exe", "ffmpeg"] {
                for candidate in [parent.join(name), parent.join("bin").join(name)] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    let resource = crate::resolve_resource_file(app, "bin/ffmpeg.exe");
    if resource.is_file() {
        return Some(resource);
    }
    let resource = crate::resolve_resource_file(app, "bin/ffmpeg");
    if resource.is_file() {
        return Some(resource);
    }
    Some(PathBuf::from(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
}

/// Encodes mono f32 PCM to MP3 via the available/bundled ffmpeg binary, at
/// [`EPISODE_TEMPO`].
fn encode_mp3_with_binary(binary: &Path, samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let wav_path = dir.path().join("podcast.wav");
    let mp3_path = dir.path().join("podcast.mp3");
    std::fs::write(&wav_path, wav_bytes(samples, sample_rate))
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let mut command = Command::new(binary);
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "wav",
        "-i",
    ]);
    command
        .arg(&wav_path)
        .args(["-filter:a", &format!("atempo={EPISODE_TEMPO}")])
        .args(["-codec:a", "libmp3lame", "-b:a", "64k", "-f", "mp3"])
        .arg(&mp3_path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        command.creation_flags(0x0800_0000 | 0x0000_4000);
    }
    let output = command
        .output()
        .map_err(|e| format!("MP3 encoder is unavailable: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "MP3 encoding failed: {}",
            stderr.lines().last().unwrap_or("ffmpeg exited with an error")
        ));
    }
    let bytes = std::fs::read(&mp3_path).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    if !looks_like_mp3(&bytes) {
        return Err("MP3 encoder produced invalid output".into());
    }
    Ok(bytes)
}

fn encode_mp3(app: &tauri::AppHandle, samples: &[f32], sample_rate: u32) -> Result<Vec<u8>, String> {
    let binary = find_ffmpeg(app)
        .ok_or_else(|| "MP3 encoder (ffmpeg) is unavailable. Install ffmpeg or bundle it with Prism.".to_string())?;
    encode_mp3_with_binary(&binary, samples, sample_rate)
}

/// Computes the vault media path for a podcast artifact, rejecting unsafe IDs.
pub fn podcast_media_path(vault_root: &Path, artifact_id: &str) -> Result<PathBuf, String> {
    let safe = !artifact_id.is_empty()
        && artifact_id.len() <= 128
        && artifact_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
    if !safe {
        return Err("INVALID_INPUT: Invalid podcast artifact id".into());
    }
    let path = vault_root
        .join(".prism")
        .join("study")
        .join("media")
        .join(format!("{artifact_id}.mp3"));
    Ok(path)
}

/// Normalizes a media path for IPC responses (strips Windows `\\?\` prefixes).
pub fn normalize_audio_path(path: &Path) -> String {
    crate::path_util::path_id(path)
}

// ---------------------------------------------------------------------------
// ONNX engine.
// ---------------------------------------------------------------------------

/// Longest text handed to the model at once. Chatterbox-Nano drifts on long
/// inputs and has a hard limit on output length.
const MAX_CHUNK_CHARS: usize = 300;
/// A trailing chunk shorter than this joins its neighbour: very short lines are
/// where the model is most likely to invent sounds.
const MIN_CHUNK_CHARS: usize = 40;
/// Pause between chunks of one turn. Chunks already end in natural silence.
const CHUNK_PAUSE_MS: u32 = MIN_PAUSE_MS;
const SPEECH_TOKENS_PER_SECOND: f32 = 25.0;
const MAX_TAKES: u64 = 4;

/// Shortest and longest believable duration for speaking `text`, in seconds.
fn plausible_seconds(text: &str) -> (f32, f32) {
    let chars = text.chars().count() as f32;
    (chars / 32.0, chars / 7.0 + 2.5)
}

fn max_speech_tokens(text: &str) -> usize {
    (plausible_seconds(text).1 * SPEECH_TOKENS_PER_SECOND).ceil() as usize
}

/// Runs `take` until it gives a complete line of believable length. Sampling
/// occasionally skips words or never stops; a new seed fixes that.
fn best_take(
    text: &str,
    mut take: impl FnMut(u64) -> Result<Take, String>,
) -> Result<Vec<f32>, String> {
    let (shortest, longest) = plausible_seconds(text);
    for attempt in 0..MAX_TAKES {
        let result = take(attempt)?;
        let seconds = result.samples.len() as f32 / SAMPLE_RATE as f32;
        if result.finished && (shortest..=longest).contains(&seconds) {
            return Ok(result.samples);
        }
    }
    let preview: String = text.chars().take(60).collect();
    Err(format!("the voice model could not speak \"{preview}\" clearly"))
}

/// Turns script text into plain words: markdown, links, citations and symbols
/// are written for the eye and come out as noise when read aloud.
pub(crate) fn spoken_text(text: &str) -> String {
    static RULES: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        [
            (r"\[\[[^\]|]*\|([^\]]*)\]\]", "$1"),
            (r"\[\[([^\]]*)\]\]", "$1"),
            (r"!?\[([^\]]*)\]\([^)]*\)", "$1"),
            (r"(?i)\b(?:https?://|www\.)\S*[^\s.,;:!?)]", ""),
            // Citation markers and stage directions.
            (r"\[[^\]]*\]", ""),
            (r"(?i)\(\s*(?:note|web|source)\s*:[^)]*\)", ""),
            (r"(?m)^\s*(?:#{1,6}|>|[-*+])\s+", ""),
            (r"(\d)\s*[–—-]\s*(\d)", "$1 to $2"),
            (r"\s*[–—]\s*|\s+-+\s+", ", "),
            (r"[*_`~#|<>{}\\^]+", " "),
        ]
        .into_iter()
        .map(|(pattern, with)| (regex::Regex::new(pattern).expect("valid pattern"), with))
        .collect()
    });
    let mut out = text.to_string();
    for (pattern, with) in rules {
        out = pattern.replace_all(&out, *with).into_owned();
    }
    let mut plain = String::with_capacity(out.len());
    for ch in out.chars() {
        match ch {
            '‘' | '’' => plain.push('\''),
            '“' | '”' | '«' | '»' => plain.push('"'),
            '…' => plain.push_str("..."),
            '&' => plain.push_str(" and "),
            '%' => plain.push_str(" percent"),
            '°' => plain.push_str(" degrees "),
            '=' => plain.push_str(" equals "),
            '+' => plain.push_str(" plus "),
            '×' => plain.push_str(" times "),
            '≈' => plain.push_str(" about "),
            '/' => plain.push(' '),
            ch if ch.is_alphanumeric() || ch.is_whitespace() => plain.push(ch),
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '(' | ')' | '-' | '$' | '£' | '€' => {
                plain.push(ch)
            }
            _ => plain.push(' '),
        }
    }
    static SPACE_BEFORE_MARK: OnceLock<regex::Regex> = OnceLock::new();
    let joined = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    SPACE_BEFORE_MARK
        .get_or_init(|| regex::Regex::new(r"\s+([.,;:!?])").expect("valid pattern"))
        .replace_all(&joined, "$1")
        .into_owned()
}

/// Splits after any character in `marks` that is followed by whitespace.
fn split_after<'a>(text: &'a str, marks: &[char]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let end = at + ch.len_utf8();
        let next_is_space = chars.peek().is_some_and(|(_, next)| next.is_whitespace());
        if next_is_space && marks.contains(&ch) {
            out.push(text[start..end].trim());
            start = end;
        }
    }
    out.push(text[start..].trim());
    out.retain(|part| !part.is_empty());
    out
}

/// Splits spoken text into chunks of at most [`MAX_CHUNK_CHARS`] (a short tail
/// may go slightly over), preferring sentence ends, then clause ends, then
/// spaces. No words are dropped.
fn speech_chunks(text: &str) -> Vec<String> {
    let len = |text: &str| text.chars().count();
    let mut pieces: Vec<&str> = Vec::new();
    for sentence in split_after(text, &['.', '!', '?', '"']) {
        if len(sentence) <= MAX_CHUNK_CHARS {
            pieces.push(sentence);
            continue;
        }
        for clause in split_after(sentence, &[',', ';', ':']) {
            if len(clause) <= MAX_CHUNK_CHARS {
                pieces.push(clause);
            } else {
                pieces.extend(clause.split_whitespace());
            }
        }
    }
    let mut chunks: Vec<String> = Vec::new();
    for piece in pieces {
        match chunks.last_mut() {
            Some(last)
                if len(last) + 1 + len(piece) <= MAX_CHUNK_CHARS
                    || len(piece) < MIN_CHUNK_CHARS && len(last) <= MAX_CHUNK_CHARS =>
            {
                last.push(' ');
                last.push_str(piece);
            }
            _ => chunks.push(piece.to_string()),
        }
    }
    chunks.retain(|chunk| chunk.chars().any(char::is_alphanumeric));
    for chunk in &mut chunks {
        if chunk.ends_with(|ch: char| ch.is_alphanumeric()) {
            chunk.push('.');
        }
    }
    chunks
}

fn load_onnx_session(path: &Path, threads: usize) -> Result<Session, String> {
    if !path.is_file() {
        return Err(format!("Missing model file {}", path.display()));
    }
    Session::builder()
        .map_err(|e| e.to_string())?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| e.to_string())?
        .with_intra_threads(threads)
        .map_err(|e| e.to_string())?
        .with_inter_threads(1)
        .map_err(|e| e.to_string())?
        .commit_from_file(path)
        .map_err(|e| format!("Could not load Chatterbox-Nano graph {}: {e}", path.display()))
}

/// Builds the text prompt ids for `embed_tokens`: at most [`MAX_TEXT_TOKENS`]
/// ids ending with two `<|endoftext|>` (`50256`) ids.
///
/// Chatterbox-Nano's `embed_tokens` graph embeds `input_ids[..-2]` with the
/// text table and routes the two trailing ids through the speech embedding
/// table (mapping `50256` to [`START_SPEECH_TOKEN`]). This tokenizer's
/// `TemplateProcessing` already appends those two ids; keep them when
/// truncating long prompts (and append them defensively if absent), otherwise
/// the final text tokens would index past the 6563-row speech table.
fn prompt_text_ids(ids: &[u32]) -> Vec<i64> {
    let has_eos_suffix = ids.len() >= 2
        && ids[ids.len() - 2] as i64 == TEXT_EOS_TOKEN
        && ids[ids.len() - 1] as i64 == TEXT_EOS_TOKEN;
    let text_len = if has_eos_suffix {
        ids.len() - 2
    } else {
        ids.len()
    };
    let keep = text_len.min(MAX_TEXT_TOKENS - 2);
    let mut text_ids: Vec<i64> = ids[..keep].iter().map(|id| *id as i64).collect();
    text_ids.extend([TEXT_EOS_TOKEN; 2]);
    text_ids
}

fn output_tensor_f32<'a>(
    outputs: &'a ort::SessionOutputs<'_, '_>,
    name: &str,
    index: usize,
) -> Result<ArrayD<f32>, String> {
    let value = outputs.get(name).or_else(|| {
        let key = outputs.keys().nth(index).copied()?;
        outputs.get(key)
    });
    let value = value.ok_or_else(|| format!("Chatterbox-Nano output '{name}' missing"))?;
    value
        .try_extract_tensor::<f32>()
        .map(|view| view.to_owned())
        .map_err(|e| format!("Chatterbox-Nano output '{name}': {e}"))
}

fn output_tensor_i64<'a>(
    outputs: &'a ort::SessionOutputs<'_, '_>,
    name: &str,
    index: usize,
) -> Result<ArrayD<i64>, String> {
    let value = outputs.get(name).or_else(|| {
        let key = outputs.keys().nth(index).copied()?;
        outputs.get(key)
    });
    let value = value.ok_or_else(|| format!("Chatterbox-Nano output '{name}' missing"))?;
    value
        .try_extract_tensor::<i64>()
        .map(|view| view.to_owned())
        .map_err(|e| format!("Chatterbox-Nano output '{name}': {e}"))
}

/// How much of the voice clip the decoder hears, in speech tokens (4 seconds).
/// It processes this again for every line, so a whole clip costs a lot of time
/// without sounding any closer to the voice.
const DECODER_CLIP_TOKENS: usize = 100;
/// `speaker_features` has two frames for each speech token.
const FRAMES_PER_TOKEN: usize = 2;

/// Speech-encoder output for one voice clip. It depends only on the clip, so it
/// is computed once per voice and reused for every line that voice speaks.
struct VoiceConditioning {
    audio_features: ArrayD<f32>,
    audio_tokens: Vec<i64>,
    speaker_embeddings: ArrayD<f32>,
    speaker_features: ArrayD<f32>,
}

/// The graphs run mostly serially, so extra threads hardly speed up one line.
/// Speaking several lines at once does. One thread also means ONNX Runtime runs
/// on the calling thread, so [`yield_to_other_work`] covers all of the maths:
/// ONNX Runtime's own pool threads would run at normal priority.
const THREADS_PER_LINE: usize = 1;
const MAX_LINES_AT_ONCE: usize = 4;

fn lines_at_once() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get() / 3)
        .unwrap_or(1)
        .clamp(1, MAX_LINES_AT_ONCE)
}

/// Lines that may be spoken at once right now; never less than one.
///
/// This does not back off when other programs are busy. That was measured: it made
/// voicing slower without making the computer more responsive, because
/// [`yield_to_other_work`] already lets other programs go first.
fn lines_allowed() -> usize {
    if memory_is_low() { 1 } else { lines_at_once() }
}

/// Each extra line needs up to 150 MB; using the last of the memory would make
/// the whole computer stall.
fn memory_is_low() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: a zeroed MEMORYSTATUSEX with its length set is what the call expects.
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            GlobalMemoryStatusEx(&mut status) != 0 && status.dwMemoryLoad >= 90
        }
    }
    #[cfg(not(windows))]
    false
}

/// Lets everything else on the computer, Prism's window included, use the CPU
/// before the calling thread does.
fn yield_to_other_work() {
    #[cfg(windows)]
    // SAFETY: the pseudo-handle always refers to the calling thread.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
    }
    #[cfg(target_os = "macos")]
    // SAFETY: only changes the calling thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: on Linux, id 0 is the calling thread.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

/// Runs `speak` for every index in `0..total` on `workers` low-priority threads
/// and returns the results in order. `allowed` is asked before every line how many
/// of them may be busy; the first always is. `on_done` receives the number finished so far. The
/// first error stops the remaining work.
fn speak_all(
    total: usize,
    workers: usize,
    allowed: &(dyn Fn() -> usize + Sync),
    speak: &(dyn Fn(usize) -> Result<Vec<f32>, String> + Sync),
    on_done: &mut dyn FnMut(usize),
) -> Result<Vec<Vec<f32>>, String> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let mut lines: Vec<Vec<f32>> = vec![Vec::new(); total];
    let mut failure = None;
    std::thread::scope(|threads| {
        let (sender, results) = std::sync::mpsc::channel();
        for worker in 0..workers.clamp(1, total.max(1)) {
            let sender = sender.clone();
            let (next, stop) = (&next, &stop);
            threads.spawn(move || {
                yield_to_other_work();
                while !stop.load(Ordering::Relaxed) {
                    if worker > 0 && worker >= allowed() {
                        if next.load(Ordering::Relaxed) >= total {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= total || sender.send((index, speak(index))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut done = 0;
        for (index, result) in results {
            match result {
                Ok(samples) => {
                    lines[index] = samples;
                    done += 1;
                    if failure.is_none() {
                        on_done(done);
                    }
                }
                Err(error) => {
                    stop.store(true, Ordering::Relaxed);
                    failure.get_or_insert(error);
                }
            }
        }
    });
    failure.map_or(Ok(lines), Err)
}

/// One attempt at speaking a chunk of text.
struct Take {
    samples: Vec<f32>,
    /// Whether the model ended the line itself rather than hitting the limit.
    finished: bool,
}

struct ChatterboxEngine {
    voices: Mutex<HashMap<&'static str, Arc<VoiceConditioning>>>,
    embed_tokens: Session,
    speech_encoder: Session,
    language_model: Session,
    conditional_decoder: Session,
    tokenizer: Tokenizer,
}

#[cfg(target_os = "windows")]
fn initialize_runtime() -> Result<(), String> {
    #[cfg(test)]
    if TEST_RUNTIME_READY.load(Ordering::SeqCst) {
        return Ok(());
    }
    crate::engine::embeddings::initialize_windows_runtime()
}

impl ChatterboxEngine {
    fn load(weights_dir: &Path) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        initialize_runtime()?;
        let tokenizer = Tokenizer::from_file(weights_dir.join("tokenizer.json"))
            .map_err(|e| format!("MODEL_INVALID: tokenizer: {e}"))?;
        let threads = THREADS_PER_LINE;
        Ok(Self {
            voices: Mutex::new(HashMap::new()),
            embed_tokens: load_onnx_session(&weights_dir.join("embed_tokens_q4.onnx"), threads)?,
            speech_encoder: load_onnx_session(
                &weights_dir.join("speech_encoder_q4.onnx"),
                threads,
            )?,
            language_model: load_onnx_session(
                &weights_dir.join("language_model_q4.onnx"),
                threads,
            )?,
            conditional_decoder: load_onnx_session(
                &weights_dir.join("conditional_decoder_q4f16.onnx"),
                threads,
            )?,
            tokenizer,
        })
    }

    fn embed_text(&self, ids: &[i64]) -> Result<ArrayD<f32>, String> {
        let shape = [1usize, ids.len()];
        let array = Array2::from_shape_vec(shape, ids.to_vec())
            .map_err(|e| format!("input_ids shape: {e}"))?;
        let output = self
            .embed_tokens
            .run(
                ort::inputs!["input_ids" => Value::from_array(array)?]
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("embed_tokens inference failed: {e}"))?;
        output_tensor_f32(&output, "inputs_embeds", 0)
    }

    fn conditioning(&self, voice: &VoiceSpec) -> Result<Arc<VoiceConditioning>, String> {
        let mut voices = self
            .voices
            .lock()
            .map_err(|_| "voice cache lock poisoned".to_string())?;
        if let Some(ready) = voices.get(voice.id) {
            return Ok(ready.clone());
        }
        let clip = decode_wav_mono(voice.clip, SAMPLE_RATE)?;
        let clip = Array2::from_shape_vec((1, clip.len()), clip)
            .map_err(|e| format!("reference audio shape: {e}"))?;
        let outputs = self
            .speech_encoder
            .run(
                ort::inputs!["audio_values" => Value::from_array(clip)?]
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("speech_encoder inference failed: {e}"))?;
        let mut audio_tokens: Vec<i64> = output_tensor_i64(&outputs, "audio_tokens", 1)?
            .iter()
            .copied()
            .collect();
        audio_tokens.truncate(DECODER_CLIP_TOKENS);
        let mut speaker_features = output_tensor_f32(&outputs, "speaker_features", 3)?;
        let frames = (audio_tokens.len() * FRAMES_PER_TOKEN).min(speaker_features.shape()[1]);
        speaker_features.slice_axis_inplace(Axis(1), (..frames).into());
        let ready = Arc::new(VoiceConditioning {
            audio_features: output_tensor_f32(&outputs, "audio_features", 0)?,
            audio_tokens,
            speaker_embeddings: output_tensor_f32(&outputs, "speaker_embeddings", 2)?,
            speaker_features: speaker_features.as_standard_layout().into_owned(),
        });
        voices.insert(voice.id, ready.clone());
        Ok(ready)
    }

    /// Speaks `text` of any length: cleans it up for speech, splits it into
    /// chunks the model handles reliably and joins the results.
    fn synthesize(
        &self,
        voice: &VoiceSpec,
        text: &str,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Vec<f32>, String> {
        let mut parts = Vec::new();
        for (index, chunk) in speech_chunks(&spoken_text(text)).iter().enumerate() {
            let seed = voice.seed ^ 0x9e37_79b9_7f4a_7c15 ^ ((index as u64) << 32);
            parts.push(best_take(chunk, |attempt| {
                self.synthesize_chunk(
                    voice,
                    chunk,
                    seed.wrapping_add(attempt.wrapping_mul(0xd1b5_4a32_d192_ed03)),
                    check,
                )
            })?);
        }
        let pauses = vec![CHUNK_PAUSE_MS; parts.len()];
        Ok(stitch_segments(&parts, &pauses, SAMPLE_RATE))
    }

    fn synthesize_chunk(
        &self,
        voice: &VoiceSpec,
        text: &str,
        seed: u64,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Take, String> {
        let max_new_tokens = max_speech_tokens(text);
        check()?;
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| format!("tokenizer encode failed: {e}"))?;
        let text_ids = prompt_text_ids(encoding.get_ids());
        if text_ids.len() <= 2 {
            return Err("tokenizer produced no input tokens".into());
        }
        let conditioning = self.conditioning(voice)?;

        let text_embeds = self.embed_text(&text_ids)?;
        let mut embeds = ndarray::concatenate(
            Axis(1),
            &[conditioning.audio_features.view(), text_embeds.view()],
        )
        .map_err(|e| format!("conditioning concat failed: {e}"))?;
        let sequence_length = embeds.shape()[1];
        let mut attention_mask =
            Array2::<i64>::ones((1, sequence_length));
        let mut position_ids = Array2::<i64>::from_shape_fn((1, sequence_length), |(_, col)| col as i64);
        let cache_names: Vec<String> = self
            .language_model
            .inputs
            .iter()
            .map(|input| input.name.clone())
            .filter(|name| name.starts_with("past_key_values."))
            .collect();
        if cache_names.len() != KV_LAYERS * 2 {
            return Err(format!(
                "unexpected KV-cache layout: expected {} inputs, found {}",
                KV_LAYERS * 2,
                cache_names.len()
            ));
        }
        // The cache grows with every token, so it is handed from one step to the
        // next without copying.
        let mut cache: HashMap<String, DynValue> = HashMap::with_capacity(cache_names.len());
        for name in &cache_names {
            let empty = Array4::<f32>::zeros((1, KV_HEADS, 0, KV_DIM)).into_dyn();
            cache.insert(
                name.clone(),
                Value::from_array(empty).map_err(|e| e.to_string())?.into(),
            );
        }
        let mut history: Vec<i64> = vec![START_SPEECH_TOKEN];
        let mut generated: Vec<i64> = Vec::new();
        let mut reached_eos = false;
        let mut rng = SmallRng::new(seed);
        for _step in 0..max_new_tokens {
            check()?;
            let mut inputs: Vec<(String, DynValue)> = Vec::with_capacity(3 + cache_names.len());
            inputs.push((
                "inputs_embeds".into(),
                Value::from_array(embeds.clone())
                    .map_err(|e| e.to_string())?
                    .into(),
            ));
            inputs.push((
                "attention_mask".into(),
                Value::from_array(attention_mask.clone())
                    .map_err(|e| e.to_string())?
                    .into(),
            ));
            inputs.push((
                "position_ids".into(),
                Value::from_array(position_ids.clone())
                    .map_err(|e| e.to_string())?
                    .into(),
            ));
            for name in &cache_names {
                let tensor = cache
                    .remove(name)
                    .ok_or_else(|| format!("KV cache entry {name} missing"))?;
                inputs.push((name.clone(), tensor));
            }
            let mut outputs = self
                .language_model
                .run(SessionInputs::from(inputs))
                .map_err(|e| format!("language_model inference failed: {e}"))?;
            let logits_array = output_tensor_f32(&outputs, "logits", 0)?;
            let last = logits_array.shape()[1].saturating_sub(1);
            let logits: Vec<f32> = logits_array
                .index_axis(Axis(1), last)
                .index_axis(Axis(0), 0)
                .iter()
                .copied()
                .collect();
            let token = sample_speech_token(
                &logits,
                &history,
                &mut rng,
                0.8,
                1000,
                0.95,
                1.2,
            );
            history.push(token);
            generated.push(token);
            if token == STOP_SPEECH_TOKEN {
                reached_eos = true;
                break;
            }
            for name in &cache_names {
                let present_name = name.replacen("past_key_values.", "present.", 1);
                let value = outputs
                    .remove(present_name.as_str())
                    .ok_or_else(|| format!("KV cache output {present_name} missing"))?;
                cache.insert(name.clone(), value);
            }
            drop(outputs);
            let previous_len = attention_mask.shape()[1];
            let mut next_mask = Array2::<i64>::zeros((1, previous_len + 1));
            next_mask
                .slice_mut(ndarray::s![.., ..previous_len])
                .assign(&attention_mask);
            next_mask[[0, previous_len]] = 1;
            attention_mask = next_mask;
            let next_position = position_ids[[0, position_ids.shape()[1] - 1]] + 1;
            position_ids = Array2::<i64>::from_elem((1, 1), next_position);
            embeds = self.embed_text(&[token])?;
        }
        if reached_eos {
            generated.pop();
        }
        let mut speech_tokens = conditioning.audio_tokens.clone();
        speech_tokens.extend(generated.iter().copied());
        speech_tokens.extend([SILENCE_TOKEN; 3]);
        let speech_array = Array2::from_shape_vec((1, speech_tokens.len()), speech_tokens)
            .map_err(|e| format!("speech token shape: {e}"))?;
        let decoder_outputs = self
            .conditional_decoder
            .run(
                ort::inputs![
                    "speech_tokens" => Value::from_array(speech_array)?,
                    "speaker_embeddings" => Value::from_array(conditioning.speaker_embeddings.view())?,
                    "speaker_features" => Value::from_array(conditioning.speaker_features.view())?,
                ]
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("conditional_decoder inference failed: {e}"))?;
        let waveform = output_tensor_f32(&decoder_outputs, "waveform", 0)?;
        let mut samples: Vec<f32> = waveform.iter().copied().collect();
        if samples.is_empty() {
            return Err("conditional decoder returned no audio".into());
        }
        for sample in samples.iter_mut() {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        let peak = samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        if peak > 1.0 {
            for sample in samples.iter_mut() {
                *sample /= peak;
            }
        }
        Ok(Take {
            samples,
            finished: reached_eos,
        })
    }
}

fn ensure_engine(app: &tauri::AppHandle) -> Result<Arc<ChatterboxEngine>, String> {
    let paths = ensure_model(app)?;
    // Held while loading, so quick repeated requests cannot load the model twice.
    let mut cached = ENGINE_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    ENGINE_USES.fetch_add(1, Ordering::SeqCst);
    if let Some((cached_paths, engine)) = cached.as_ref() {
        if cached_paths == &paths {
            return Ok(engine.clone());
        }
    }
    let engine = Arc::new(ChatterboxEngine::load(&paths.weights_dir)?);
    *cached = Some((paths, engine.clone()));
    Ok(engine)
}

/// Frees the model's memory once nothing has used it for [`ENGINE_IDLE`].
/// Create one before calling [`ensure_engine`], so it is dropped last.
struct ReleaseEngineWhenIdle;
impl Drop for ReleaseEngineWhenIdle {
    fn drop(&mut self) {
        let uses = ENGINE_USES.load(Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(ENGINE_IDLE);
            let Some(cell) = ENGINE_CACHE.get() else { return };
            let mut cached = cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let in_use = cached.as_ref().is_some_and(|(_, engine)| Arc::strong_count(engine) > 1);
            if ENGINE_USES.load(Ordering::SeqCst) == uses && !in_use {
                *cached = None;
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Deterministic PRNG and speech-token sampling.
// ---------------------------------------------------------------------------

pub(crate) struct SmallRng(u64);
impl SmallRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed })
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}

/// Samples one speech token from the LM logits with repetition penalty, top-k
/// and top-p filtering. `temperature <= 0` selects greedy decoding.
pub(crate) fn sample_speech_token(
    logits: &[f32],
    history: &[i64],
    rng: &mut SmallRng,
    temperature: f32,
    top_k: usize,
    top_p: f32,
    repetition_penalty: f32,
) -> i64 {
    if logits.is_empty() {
        return STOP_SPEECH_TOKEN;
    }
    let mut scores: Vec<f32> = logits.to_vec();
    if repetition_penalty != 1.0 {
        let seen: HashSet<i64> = history.iter().copied().collect();
        for token in seen {
            if token >= 0 && (token as usize) < scores.len() {
                let value = scores[token as usize];
                scores[token as usize] = if value < 0.0 {
                    value * repetition_penalty
                } else {
                    value / repetition_penalty
                };
            }
        }
    }
    if temperature <= 0.0 || !temperature.is_finite() {
        return scores
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(index, _)| index as i64)
            .unwrap_or(0);
    }
    let mut indexed: Vec<(usize, f32)> = scores
        .iter()
        .enumerate()
        .map(|(index, value)| (index, *value / temperature))
        .collect();
    indexed.sort_by(|(_, a), (_, b)| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    if top_k > 0 && top_k < indexed.len() {
        indexed.truncate(top_k);
    }
    let max_score = indexed.first().map(|(_, score)| *score).unwrap_or(0.0);
    let mut probs: Vec<(usize, f32)> = indexed
        .into_iter()
        .map(|(index, score)| (index, (score - max_score).exp()))
        .collect();
    let total: f32 = probs.iter().map(|(_, p)| *p).sum();
    if !(total > 0.0) || !total.is_finite() {
        return scores
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(index, _)| index as i64)
            .unwrap_or(0);
    }
    for (_, probability) in probs.iter_mut() {
        *probability /= total;
    }
    let mut kept: Vec<(usize, f32)> = Vec::with_capacity(probs.len());
    let mut cumulative = 0f32;
    for (index, probability) in probs {
        kept.push((index, probability));
        cumulative += probability;
        if top_p > 0.0 && top_p < 1.0 && cumulative >= top_p {
            break;
        }
    }
    let kept_total: f32 = kept.iter().map(|(_, p)| *p).sum();
    let mut threshold = rng.next_f32() * kept_total.max(f32::EPSILON);
    for (index, probability) in kept {
        if threshold <= probability {
            return index as i64;
        }
        threshold -= probability;
    }
    scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(index, _)| index as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tauri commands.
// ---------------------------------------------------------------------------

fn preview_voice_inner(app: &tauri::AppHandle, voice_id: &str) -> Result<Vec<u8>, String> {
    let voice = voice_spec(voice_id).ok_or_else(|| {
        format!(
            "INVALID_INPUT: Unknown podcast voice profile '{}'",
            voice_id
        )
    })?;
    let cache_dir = cache_dir(app)?;
    let cached = preview_path(&cache_dir, voice.id);
    if let Ok(bytes) = std::fs::read(&cached) {
        if bytes.len() > 44 && bytes.starts_with(b"RIFF") {
            return Ok(bytes);
        }
    }
    let paths = ensure_model(app).map_err(|error| format!("TTS_NOT_READY: {error}"))?;
    let _release = ReleaseEngineWhenIdle;
    let engine = ensure_engine(app).map_err(|error| format!("TTS_NOT_READY: {error}"))?;
    let sample_text = format!(
        "Hi, I'm {}. This is how I sound on your podcast.",
        voice.name
    );
    let samples = speak_all(
        1,
        1,
        &|| 1,
        &|_| engine.synthesize(&voice, &sample_text, &|| Ok(())),
        &mut |_| {},
    )
    .map_err(|error| format!("TTS_FAILED: {error}"))?
    .concat();
    if samples.is_empty() {
        return Err("TTS_FAILED: Preview synthesis produced no audio".into());
    }
    let bytes = wav_bytes(&samples, SAMPLE_RATE);
    let cached = preview_path(&paths.cache_dir, voice.id);
    if let Some(parent) = cached.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        if let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) {
            if temp.write_all(&bytes).is_ok() {
                if std::fs::symlink_metadata(&cached).is_ok() {
                    let _ = std::fs::remove_file(&cached);
                }
                let _ = temp.persist(&cached);
            }
        }
    }
    Ok(bytes)
}

#[tauri::command]
pub async fn study_preview_voice(
    app: tauri::AppHandle,
    request: StudyPreviewVoiceRequest,
) -> Result<Vec<u8>, String> {
    tauri::async_runtime::spawn_blocking(move || preview_voice_inner(&app, &request.voice_id))
        .await
        .map_err(|error| error.to_string())?
}

fn map_job_error(error: String) -> String {
    if error == "Operation cancelled" {
        error
    } else if error.contains("Vault changed") {
        format!("VAULT_CHANGED: {error}")
    } else {
        error
    }
}

#[tauri::command]
pub async fn study_generate_podcast_audio(
    app: tauri::AppHandle,
    request: StudyGeneratePodcastAudioRequest,
) -> Result<PodcastAudioResult, String> {
    let scope = scope(&app, &request.vault_path)?;
    let event_vault = normalized_vault_path(&scope.root.to_string_lossy());
    tauri::async_runtime::spawn_blocking(move || {
        let request_id = request.request_id.clone();
        let key = format!("study-podcast-audio:{}", request.artifact_id);
        knowledge::jobs::run(
            &app,
            "STUDY_PODCAST_AUDIO",
            50,
            &key,
            json!({"artifactId": request.artifact_id}),
            |job| {
                check(&app, &scope).map_err(map_job_error)?;
                job.check().map_err(map_job_error)?;
                let c = db(&scope)?;
                let artifact = artifacts::get(&c, &request.artifact_id)
                    .map_err(|_| "NOT_FOUND: Podcast artifact not found".to_string())?;
                if artifact.kind != "podcast" {
                    return Err("INVALID_INPUT: Artifact is not a podcast".into());
                }
                let script = parse_podcast_script(&artifact.body)?;
                let voice_map = resolve_speaker_voices(&script, &request.speakers)?;
                let _release = ReleaseEngineWhenIdle;
                let engine = ensure_engine(&app)
                    .map_err(|error| format!("TTS_NOT_READY: {error}"))?;
                let total = script.segments.len();
                let emit = |progress: f64,
                            stage: &str,
                            current_segment: usize,
                            total_segments: usize,
                            job: &knowledge::jobs::JobContext| {
                    let _ = job.progress(progress);
                    let _ = app.emit(
                        "study-task-progress",
                        json!({
                            "vaultPath": event_vault,
                            "requestId": request_id,
                            "jobId": job.id,
                            "progress": progress,
                            "stage": stage,
                            "currentSegment": current_segment,
                            "totalSegments": total_segments,
                        }),
                    );
                };
                emit(
                    0.0,
                    &format!("Preparing podcast synthesis ({} segments)", total),
                    0,
                    total,
                    job,
                );
                let voices = script
                    .segments
                    .iter()
                    .map(|segment| {
                        voice_map.get(&segment.speaker_id).copied().ok_or_else(|| {
                            format!(
                                "INVALID_INPUT: Missing voice mapping for speaker '{}'",
                                segment.speaker_id
                            )
                        })
                    })
                    .collect::<Result<Vec<VoiceSpec>, String>>()?;
                let still_wanted = || {
                    check(&app, &scope).map_err(map_job_error)?;
                    job.check().map_err(map_job_error)
                };
                let rendered = speak_all(
                    total,
                    lines_at_once(),
                    &lines_allowed,
                    &|index| {
                        engine
                            .synthesize(&voices[index], &script.segments[index].text, &still_wanted)
                            .map_err(|error| {
                                if error == "Operation cancelled"
                                    || error.starts_with("VAULT_CHANGED:")
                                {
                                    error
                                } else {
                                    format!("GENERATION_FAILED: {error}")
                                }
                            })
                    },
                    &mut |done| {
                        emit(
                            0.02 + 0.88 * (done as f64 / total.max(1) as f64),
                            &format!("Synthesized podcast segment {done} of {total}"),
                            done,
                            total,
                            job,
                        )
                    },
                )?;
                let pauses: Vec<u32> = script
                    .segments
                    .iter()
                    .map(|segment| segment.pause_ms.unwrap_or(DEFAULT_PAUSE_MS))
                    .collect();
                let mut audio = stitch_segments(&rendered, &pauses, SAMPLE_RATE);
                if audio.is_empty() {
                    return Err("GENERATION_FAILED: Podcast synthesis produced no audio".into());
                }
                normalize_loudness(&mut audio, -16.0, 0.97);
                emit(0.92, "Encoding podcast MP3", total, total, job);
                let mp3 = encode_mp3(&app, &audio, SAMPLE_RATE)
                    .map_err(|error| format!("GENERATION_FAILED: {error}"))?;
                check(&app, &scope).map_err(map_job_error)?;
                let media_dir = scope.root.join(".prism").join("study").join("media");
                operations::validate(&scope.root, &media_dir)?;
                std::fs::create_dir_all(&media_dir).map_err(|e| format!("GENERATION_FAILED: {e}"))?;
                let audio_path = podcast_media_path(&scope.root, &artifact.id)?;
                operations::validate(&scope.root, &audio_path)?;
                let _lock = operations::lock()?;
                check(&app, &scope).map_err(map_job_error)?;
                operations::atomic_write(&audio_path, &mp3, false)
                    .map_err(|e| format!("GENERATION_FAILED: {e}"))?;
                // The progress report writes to the database.
                drop(_lock);
                emit(1.0, "Podcast audio ready", total, total, job);
                let duration_sec = audio.len() as f64 / SAMPLE_RATE as f64 / EPISODE_TEMPO;
                Ok(PodcastAudioResult {
                    artifact_id: artifact.id,
                    audio_path: normalize_audio_path(&audio_path),
                    duration_sec,
                    size_bytes: mp3.len() as u64,
                })
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_voice_profiles_cover_required_roles() {
        let ids = builtin_voice_ids();
        assert!(ids.len() >= 4 && ids.len() <= 6);
        for required in ["narrator-us", "cohost-warm", "analyst-uk", "educator-clear"] {
            let spec = voice_spec(required).unwrap_or_else(|| panic!("missing voice {required}"));
            assert!(!spec.name.is_empty());
            assert!(!spec.role.is_empty());
        }
        assert_eq!(MODEL_ID, "chatterbox-nano-110m-onnx");
        assert!(!REPO_REVISION.is_empty());
        assert!(REPO_BASE.starts_with("https://huggingface.co/"));
        assert_eq!(MODEL_FILES.len(), 10);
        let status = PodcastTtsStatus {
            state: "ready".into(),
            model: MODEL_ID.into(),
            voices: vec![PodcastVoiceStatus {
                id: "narrator-us".into(),
                name: "Alex Host".into(),
                role: "host".into(),
                sample_available: true,
            }],
            message: "Podcast TTS is ready.".into(),
        };
        let wire = serde_json::to_value(status).unwrap();
        assert_eq!(wire["model"], "chatterbox-nano-110m-onnx");
        assert_eq!(wire["voices"][0]["sampleAvailable"], true);
    }

    #[test]
    fn structured_podcast_script_parses_and_validates() {
        let body = json!({
            "title": "Episode",
            "shortfall": "",
            "speakers": [
                {"id": "host", "name": "Alex Host", "role": "host"},
                {"id": "guest", "name": "Maya Co-Host", "role": "guest"}
            ],
            "segments": [
                {"speakerId": "host", "text": "Welcome to the show.", "pauseMs": 220},
                {"speakerId": "guest", "text": "Thanks for having me."}
            ],
            "transcript": "Alex Host: Welcome to the show.\nMaya Co-Host: Thanks for having me.",
            "sourceIds": []
        });
        artifacts::validate("podcast", &body).unwrap();
        let script = parse_podcast_script(&body).unwrap();
        assert_eq!(script.speakers.len(), 2);
        assert_eq!(script.segments.len(), 2);
        assert_eq!(script.segments[0].speaker_id, "host");
        assert_eq!(script.segments[0].pause_ms, Some(220));
        assert_eq!(script.segments[1].text, "Thanks for having me.");
    }

    #[test]
    fn legacy_transcript_speaker_parser_falls_back_cleanly() {
        let body = json!({
            "title": "Legacy Episode",
            "transcript": "Host: Hello everyone.\nThis is a continuation.\nGuest: Glad to be here.\nHost: Let's begin.",
            "sourceIds": []
        });
        artifacts::validate("podcast", &body).unwrap();
        let script = parse_podcast_script(&body).unwrap();
        assert_eq!(script.speakers.len(), 2);
        assert_eq!(script.speakers[0].id, "Host");
        assert_eq!(script.speakers[0].role, "host");
        assert_eq!(script.speakers[1].role, "guest");
        assert_eq!(script.segments.len(), 3);
        assert_eq!(script.segments[0].text, "Hello everyone. This is a continuation.");
        assert_eq!(script.segments[1].speaker_id, "Guest");
        assert_eq!(script.segments[2].speaker_id, "Host");
    }

    #[test]
    fn unlabeled_transcript_defaults_to_host_segment() {
        let script = parse_podcast_script(&json!({
            "title": "Solo",
            "transcript": "A short solo episode without speaker labels."
        }))
        .unwrap();
        assert_eq!(script.speakers.len(), 1);
        assert_eq!(script.segments[0].speaker_id, "Host");
    }

    #[test]
    fn speaker_mapping_rejects_duplicates_unknown_and_missing() {
        let script = parse_podcast_script(&json!({
            "title": "Episode",
            "speakers": [{"id": "Host", "name": "Host", "role": "host"}, {"id": "Guest", "name": "Guest", "role": "guest"}],
            "segments": [
                {"speakerId": "Host", "text": "Hello"},
                {"speakerId": "Guest", "text": "Hi"}
            ],
            "transcript": "Host: Hello\nGuest: Hi"
        }))
        .unwrap();
        let valid = vec![
            SpeakerMapping { speaker_id: "Host".into(), voice_id: "narrator-us".into() },
            SpeakerMapping { speaker_id: "Guest".into(), voice_id: "cohost-warm".into() },
        ];
        assert_eq!(resolve_speaker_voices(&script, &valid).unwrap().len(), 2);
        // Case-insensitive fallback for legacy labels.
        let case_insensitive = vec![
            SpeakerMapping { speaker_id: "host".into(), voice_id: "narrator-us".into() },
            SpeakerMapping { speaker_id: "guest".into(), voice_id: "cohost-warm".into() },
        ];
        assert!(resolve_speaker_voices(&script, &case_insensitive).is_ok());
        let duplicate = vec![
            SpeakerMapping { speaker_id: "Host".into(), voice_id: "narrator-us".into() },
            SpeakerMapping { speaker_id: "Host".into(), voice_id: "cohost-warm".into() },
        ];
        assert!(resolve_speaker_voices(&script, &duplicate).unwrap_err().contains("Duplicate"));
        let unknown_voice = vec![
            SpeakerMapping { speaker_id: "Host".into(), voice_id: "missing-voice".into() },
            SpeakerMapping { speaker_id: "Guest".into(), voice_id: "cohost-warm".into() },
        ];
        assert!(resolve_speaker_voices(&script, &unknown_voice).unwrap_err().contains("Unknown podcast voice"));
        let missing = vec![
            SpeakerMapping { speaker_id: "Host".into(), voice_id: "narrator-us".into() },
        ];
        assert!(resolve_speaker_voices(&script, &missing).unwrap_err().contains("Missing voice mapping"));
        assert!(resolve_speaker_voices(&script, &[]).unwrap_err().contains("at least one"));
    }

    #[test]
    fn wav_encoding_decoding_and_pcm_stitching() {
        let samples: Vec<f32> = (0..240).map(|i| (i as f32 / 240.0 * std::f32::consts::TAU).sin() * 0.5).collect();
        let wav = wav_bytes(&samples, 24_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24_000);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        let decoded = decode_wav_mono(&wav, 24_000).unwrap();
        assert_eq!(decoded.len(), samples.len());
        assert!((decoded[10] - samples[10]).abs() < 0.001);

        let stitched = stitch_segments(
            &[vec![0.1; 100], vec![0.2; 50], vec![0.3; 25]],
            &[10, 9_999],
            1_000,
        );
        // Clamps pauses to 150 ms and 350 ms.
        assert_eq!(stitched.len(), 100 + 150 + 50 + 350 + 25);
        assert_eq!(stitched[0], 0.1);
        assert_eq!(stitched[100 + 150], 0.2);
        assert_eq!(stitched[100 + 150 + 50 + 350], 0.3);
    }

    #[test]
    fn loudness_normalization_targets_rms_and_limits_peaks() {
        let mut samples: Vec<f32> = (0..4_800)
            .map(|i| (i as f32 * 0.05).sin() * 0.01)
            .collect();
        normalize_loudness(&mut samples, -20.0, 0.9);
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        let expected = 10f32.powf(-20.0 / 20.0);
        assert!((rms - expected).abs() < 0.005, "rms={rms} expected={expected}");
        let peak = samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak <= 0.9001, "peak={peak}");
        // Silence stays silent.
        let mut silence = vec![0.0f32; 100];
        normalize_loudness(&mut silence, -16.0, 0.97);
        assert!(silence.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn media_paths_are_safe_and_normalized() {
        let root = Path::new(r"\\?\C:\Vaults\Research");
        let path = podcast_media_path(root, "podcast-artifact-id").unwrap();
        let normalized = normalize_audio_path(&path);
        let slashed = normalized.replace('\\', "/");
        assert!(slashed.ends_with(".prism/study/media/podcast-artifact-id.mp3"), "{normalized}");
        assert!(!normalized.starts_with(r"\\?\"));
        assert!(podcast_media_path(root, "../escape").is_err());
        assert!(podcast_media_path(root, "bad/id").is_err());
        assert!(looks_like_mp3(b"ID3\x04\x00\x00"));
        assert!(looks_like_mp3(&[0xff, 0xfb, 0x90, 0x00]));
        assert!(!looks_like_mp3(b"RIFF"));
    }

    #[test]
    fn mp3_encoder_produces_mp3_when_ffmpeg_is_available() {
        let samples: Vec<f32> = (0..4_800)
            .map(|i| (i as f32 / 24_000.0 * 440.0 * std::f32::consts::TAU).sin() * 0.2)
            .collect();
        let available = Command::new(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
            .arg("-version")
            .output()
            .is_ok();
        if available {
            let bytes = encode_mp3_with_binary(
                Path::new(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }),
                &samples,
                24_000,
            )
            .unwrap();
            assert!(looks_like_mp3(&bytes));
            assert!(bytes.len() > 256);
        } else {
            assert!(encode_mp3_with_binary(Path::new("definitely-missing-ffmpeg"), &samples, 24_000).is_err());
        }
    }

    #[test]
    fn deterministic_sampling_can_be_greedy_and_respects_penalty() {
        let logits = vec![0.1, 2.0, 1.5, -1.0];
        let mut rng = SmallRng::new(42);
        assert_eq!(sample_speech_token(&logits, &[], &mut rng, 0.0, 10, 1.0, 1.0), 1);
        // A strong repetition penalty on token 1 makes token 2 the greedy choice.
        let mut rng = SmallRng::new(42);
        assert_eq!(
            sample_speech_token(&logits, &[1], &mut rng, 0.0, 10, 1.0, 10.0),
            2
        );
        let seeded = |seed: u64| {
            let mut rng = SmallRng::new(seed);
            sample_speech_token(&logits, &[], &mut rng, 0.8, 4, 0.95, 1.0)
        };
        assert_eq!(seeded(7), seeded(7));
    }

    #[test]
    fn bundled_weights_stay_untouched_and_win_over_the_cache() {
        let root = tempfile::tempdir().unwrap();
        let weights = root.path().join("bundled-weights");
        let cache = root.path().join("cache");
        std::fs::create_dir_all(&weights).unwrap();
        std::fs::write(weights.join("tokenizer.json"), b"read-only").unwrap();
        let before: Vec<_> = std::fs::read_dir(&weights)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();

        let paths = prepare_model_paths(&cache, weights.clone()).unwrap();
        assert_eq!(paths.weights_dir, weights);
        assert_eq!(paths.cache_dir, cache);

        let after: Vec<_> = std::fs::read_dir(&weights)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(before, after, "weights directory must stay untouched");
        assert!(preview_path(&cache, "narrator-us").starts_with(&cache));

        // Bundled candidates win over the cache fallback when both are ready.
        let chosen = choose_ready_weights_dir(
            &[weights.clone(), root.path().join("other")],
            &cache,
            |path| path == weights || path == cache,
        )
        .unwrap();
        assert_eq!(chosen, weights);
        let fallback = choose_ready_weights_dir(
            &[root.path().join("missing")],
            &cache,
            |path| path == cache,
        )
        .unwrap();
        assert_eq!(fallback, cache);
    }

    #[test]
    fn voice_samples_available_in_every_state_except_error() {
        for state in ["ready", "missing", "downloading"] {
            let voices = voice_statuses(state);
            assert_eq!(voices.len(), VOICE_SPECS.len());
            assert!(
                voices.iter().all(|voice| voice.sample_available),
                "state {state} should expose preview availability"
            );
        }
        let error_voices = voice_statuses("error");
        assert!(error_voices.iter().all(|voice| !voice.sample_available));
    }

    #[test]
    fn bundled_manifest_and_tauri_resources_match_model_files() {
        let manifest: JsonValue = serde_json::from_str(include_str!(
            "../../resources/models/chatterbox-nano/manifest.json"
        ))
        .unwrap();
        assert_eq!(manifest["model"], MODEL_ID);
        assert_eq!(manifest["source"], "Masterx/chatterbox-nano-ONNX");
        assert_eq!(manifest["revision"], REPO_REVISION);
        let files = manifest["files"].as_array().unwrap();
        assert_eq!(files.len(), MODEL_FILES.len());
        for (entry, spec) in files.iter().zip(MODEL_FILES.iter()) {
            assert_eq!(entry["local"], spec.local);
            assert_eq!(entry["remote"], spec.remote);
            assert_eq!(entry["size"].as_u64(), Some(spec.size));
        }
        for config in [
            include_str!("../../tauri.conf.json"),
            include_str!("../../tauri.windows.conf.json"),
        ] {
            let parsed: JsonValue = serde_json::from_str(config).unwrap();
            let resources = parsed["bundle"]["resources"].as_array().unwrap();
            assert!(
                resources
                    .iter()
                    .any(|entry| entry == "resources/models/chatterbox-nano"),
                "bundle.resources must include bundled Chatterbox-Nano weights"
            );
        }
    }

    #[test]
    fn prompt_text_ids_preserve_two_trailing_eos_and_cap_text() {
        let text = [15496, 422, 35417, 13];
        // The bundled tokenizer's TemplateProcessing already appends the two
        // 50256 ids; keep them without doubling or truncating them away.
        assert_eq!(
            prompt_text_ids(&[15496, 422, 35417, 13, 50256, 50256]),
            vec![15496, 422, 35417, 13, 50256, 50256]
        );
        // Defensive when a tokenizer config omits the trailing ids.
        assert_eq!(
            prompt_text_ids(&text),
            vec![15496, 422, 35417, 13, 50256, 50256]
        );
        let mut long_with_eos = vec![7u32; 600];
        long_with_eos.extend([50256, 50256]);
        for long in [vec![7u32; 600], long_with_eos] {
            let capped = prompt_text_ids(&long);
            assert_eq!(capped.len(), 512);
            assert!(capped[..510].iter().all(|id| *id == 7));
            assert_eq!(&capped[510..], &[50256, 50256]);
        }
        assert_eq!(prompt_text_ids(&[]), vec![50256, 50256]);
    }

    fn init_runtime_for_real_model_test() {
        #[cfg(target_os = "windows")]
        {
            if crate::engine::embeddings::initialize_windows_runtime().is_err() {
                let dll =
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("onnxruntime/onnxruntime.dll");
                assert!(
                    dll.is_file(),
                    "missing staged ONNX Runtime 1.23.2 DLL at {}",
                    dll.display()
                );
                ort::init_from(dll.to_string_lossy())
                    .commit()
                    .expect("initialize ONNX Runtime from the staged Windows DLL");
            }
            TEST_RUNTIME_READY.store(true, Ordering::SeqCst);
        }
        #[cfg(target_os = "macos")]
        {
            // `load-dynamic` resolves `libonnxruntime.dylib` from the staged
            // runtime when the test binary runs from Cargo's deps directory.
            if std::env::var_os("ORT_DYLIB_PATH").is_none() {
                let runtime =
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("onnxruntime/libonnxruntime.dylib");
                if runtime.is_file() {
                    ort::init_from(runtime.to_string_lossy())
                        .commit()
                        .expect("initialize ONNX Runtime from the staged macOS dylib");
                }
            }
        }
    }

    #[test]
    fn every_voice_has_a_usable_speech_clip() {
        for spec in &VOICE_SPECS {
            let clip = decode_wav_mono(spec.clip, SAMPLE_RATE).unwrap();
            let seconds = clip.len() as f32 / SAMPLE_RATE as f32;
            assert!((5.0..=10.0).contains(&seconds), "{}: {seconds}s", spec.id);
            let peak = clip.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            assert!((0.2..=1.0).contains(&peak), "{}: peak {peak}", spec.id);
        }
        let clips: HashSet<&[u8]> = VOICE_SPECS.iter().map(|spec| spec.clip).collect();
        assert_eq!(clips.len(), VOICE_SPECS.len(), "voices must differ");
    }

    #[test]
    fn spoken_text_drops_what_only_works_on_a_page() {
        for (written, spoken) in [
            ("**Bees** _dance_ [1].", "Bees dance."),
            ("See [[Notes/Bees|the bee note]] and [[Hives]].", "See the bee note and Hives."),
            ("Read [this](https://a.b/c) at https://a.b/c?d=1.", "Read this at."),
            ("- First\n- Second", "First Second"),
            ("From 1990–1995, 40% grew — fast.", "From 1990 to 1995, 40 percent grew, fast."),
            ("“Salt & light” isn’t A/B…", "\"Salt and light\" isn't A B..."),
            ("A well-known fact (note:abc-1).", "A well-known fact."),
            ("Café 🎉 costs $3.50!", "Café costs $3.50!"),
        ] {
            assert_eq!(spoken_text(written), spoken);
        }
    }

    #[test]
    fn speech_chunks_keep_every_word_and_respect_the_limit() {
        let sentences = "The hive wakes up early, and it stays busy. ".repeat(30);
        let run_on = "one long thought, joined by commas, ".repeat(25);
        let unbroken = "word ".repeat(200);
        for text in [sentences.as_str(), run_on.as_str(), unbroken.as_str(), "Right."] {
            let chunks = speech_chunks(text);
            for chunk in &chunks {
                assert!(chunk.chars().count() <= MAX_CHUNK_CHARS + MIN_CHUNK_CHARS + 1, "{chunk}");
            }
            let words = |text: &str| {
                text.split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect::<Vec<_>>()
            };
            assert_eq!(words(&chunks.join(" ")), words(text));
        }
        assert!(speech_chunks(&sentences).iter().all(|chunk| chunk.ends_with('.')));
        assert!(speech_chunks("...").is_empty());
    }

    #[test]
    fn bad_takes_are_retried_then_reported() {
        let text = "Honey bees talk to each other by dancing in the hive.";
        let take = |seconds: f32, finished: bool| Take {
            samples: vec![0.1; (seconds * SAMPLE_RATE as f32) as usize],
            finished,
        };
        let mut calls = 0;
        let samples = best_take(text, |attempt| {
            calls += 1;
            Ok(match attempt {
                0 => take(0.6, true),   // words skipped
                1 => take(3.0, false),  // never stopped
                _ => take(3.0, true),
            })
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(samples.len(), 3 * SAMPLE_RATE as usize);
        let error = best_take(text, |_| Ok(take(0.6, true))).unwrap_err();
        assert!(error.contains("Honey bees"), "{error}");
        let cancelled = best_take(text, |_| Err("Operation cancelled".into())).unwrap_err();
        assert_eq!(cancelled, "Operation cancelled");
    }

    #[test]
    fn lines_spoken_in_parallel_keep_their_order_and_stop_on_error() {
        let mut progress = Vec::new();
        let lines = speak_all(
            20,
            4,
            &|| 4,
            &|index| {
                std::thread::sleep(Duration::from_millis((20 - index as u64) % 5));
                Ok(vec![index as f32])
            },
            &mut |done| progress.push(done),
        )
        .unwrap();
        assert_eq!(lines, (0..20).map(|n| vec![n as f32]).collect::<Vec<_>>());
        assert_eq!(progress, (1..=20).collect::<Vec<_>>());

        let spoken = AtomicUsize::new(0);
        let error = speak_all(
            1_000,
            2,
            &|| 2,
            &|index| {
                spoken.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
                if index == 3 { Err("Operation cancelled".into()) } else { Ok(Vec::new()) }
            },
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error, "Operation cancelled");
        assert!(spoken.load(Ordering::SeqCst) < 100);
        assert!(speak_all(0, 4, &|| 4, &|_| Ok(Vec::new()), &mut |_| {}).unwrap().is_empty());
    }

    #[test]
    fn voicing_speaks_no_more_lines_at_once_than_allowed() {
        let (busy, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let lines = speak_all(
            12,
            4,
            &|| 1,
            &|index| {
                most.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(2));
                busy.fetch_sub(1, Ordering::SeqCst);
                Ok(vec![index as f32])
            },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(lines.len(), 12);
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    fn real_engine() -> Option<ChatterboxEngine> {
        let weights = PathBuf::from(std::env::var_os("PRISM_CHATTERBOX_DIR")?);
        assert!(model_ready(&weights), "incomplete model in {}", weights.display());
        init_runtime_for_real_model_test();
        Some(ChatterboxEngine::load(&weights).expect("load Chatterbox-Nano"))
    }

    /// Speaks a known text with a real voice and writes `<voice>.wav` and
    /// `<voice>.txt` to `PRISM_VOICE_OUT`, ready for a transcription check.
    /// Loudness alone cannot tell speech from babble, so listen or transcribe:
    /// `PRISM_CHATTERBOX_DIR=... PRISM_VOICE_OUT=... cargo test real_voices_speak -- --ignored --nocapture`
    /// `PRISM_VOICE_ONLY=<voice id>` limits the run to one voice.
    #[test]
    #[ignore = "requires PRISM_CHATTERBOX_DIR pointing at the Chatterbox-Nano ONNX files"]
    fn real_voices_speak() {
        let Some(engine) = real_engine() else {
            eprintln!("PRISM_CHATTERBOX_DIR is not set; skipping");
            return;
        };
        let out = std::env::var_os("PRISM_VOICE_OUT").map(PathBuf::from);
        let only = std::env::var("PRISM_VOICE_ONLY").ok();
        let text = "Welcome back to the show. Today we are looking at how honey bees tell each other where to find flowers. A bee that has found food returns to the hive and dances, and the angle of that dance points the way.";
        for voice in VOICE_SPECS.iter().filter(|v| only.as_deref().is_none_or(|id| id == v.id)) {
            let started = std::time::Instant::now();
            let samples = engine.synthesize(voice, text, &|| Ok(())).expect("synthesize");
            let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
            println!(
                "{}: {seconds:.1}s audio, {:.0} words/min, made in {:.1}s",
                voice.id,
                text.split_whitespace().count() as f32 / seconds * 60.0,
                started.elapsed().as_secs_f32()
            );
            let (shortest, longest) = plausible_seconds(text);
            assert!((shortest..=longest).contains(&seconds));
            if let Some(out) = &out {
                std::fs::write(out.join(format!("{}.wav", voice.id)), wav_bytes(&samples, SAMPLE_RATE)).unwrap();
                std::fs::write(out.join(format!("{}.txt", voice.id)), text).unwrap();
            }
        }
    }

    /// Voices a whole script (`PRISM_PODCAST_SCRIPT`, artifact body JSON) and
    /// writes the MP3 to `PRISM_PODCAST_OUT`.
    #[test]
    #[ignore = "voices a full episode; requires PRISM_CHATTERBOX_DIR and PRISM_PODCAST_SCRIPT"]
    fn real_episode_is_voiced() {
        let (Some(engine), Some(script), Some(out)) = (
            real_engine(),
            std::env::var_os("PRISM_PODCAST_SCRIPT"),
            std::env::var_os("PRISM_PODCAST_OUT"),
        ) else {
            return;
        };
        let body: JsonValue = serde_json::from_slice(&std::fs::read(script).unwrap()).unwrap();
        let script = parse_podcast_script(&body).unwrap();
        let started = std::time::Instant::now();
        let total = script.segments.len();
        let rendered = speak_all(
            total,
            lines_at_once(),
            &lines_allowed,
            &|index| {
                let segment = &script.segments[index];
                let voice = usize::from(segment.speaker_id != script.speakers[0].id);
                engine.synthesize(&VOICE_SPECS[voice], &segment.text, &|| Ok(()))
            },
            &mut |done| println!("{done}/{total} at {:.0}s", started.elapsed().as_secs_f32()),
        )
        .unwrap();
        let pauses: Vec<u32> = script.segments.iter().map(|s| s.pause_ms.unwrap_or(DEFAULT_PAUSE_MS)).collect();
        let mut audio = stitch_segments(&rendered, &pauses, SAMPLE_RATE);
        normalize_loudness(&mut audio, -16.0, 0.97);
        let minutes = audio.len() as f32 / SAMPLE_RATE as f32 / 60.0 / EPISODE_TEMPO as f32;
        let words: usize = script.segments.iter().map(|s| s.text.split_whitespace().count()).sum();
        println!(
            "EPISODE {minutes:.1} min, {words} words, {:.0} words/min, made in {:.1} min",
            words as f32 / minutes,
            started.elapsed().as_secs_f32() / 60.0
        );
        let ffmpeg = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        std::fs::write(out, encode_mp3_with_binary(Path::new(ffmpeg), &audio, SAMPLE_RATE).unwrap()).unwrap();
        assert!((15.0..=40.0).contains(&minutes), "{minutes} minutes");
    }
}

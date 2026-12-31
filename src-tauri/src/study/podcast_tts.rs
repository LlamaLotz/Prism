//! Notebook multi-speaker podcast audio generation with Chatterbox-Nano
//! (110M ONNX, quantized) running on Prism's shared `ort` ONNX Runtime.
//!
//! The four-graph ONNX package (text embeddings, reference speech encoder,
//! autoregressive speech-token model, conditional decoder/vocoder) can be
//! bundled as read-only resources under `resources/models/chatterbox-nano` or
//! downloaded on demand into the writable `<app_cache>/tts/chatterbox-nano/`
//! cache in unbundled development builds. Voice references and preview samples
//! always live in the writable cache, never in a read-only app bundle.
//! Multi-speaker scripts are parsed from the structured artifact body or from
//! legacy `Speaker: ...` transcripts.
use ndarray::{Array2, Array4, ArrayD, Axis, Ix2};
use ort::{DynValue, GraphOptimizationLevel, Session, SessionInputs, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceSpec {
    id: &'static str,
    name: &'static str,
    role: &'static str,
    f0: f32,
    formants: [f32; 3],
    seed: u64,
}

const VOICE_SPECS: [VoiceSpec; 6] = [
    VoiceSpec { id: "narrator-us", name: "Alex Host", role: "host", f0: 112.0, formants: [730.0, 1090.0, 2440.0], seed: 0x11a1 },
    VoiceSpec { id: "cohost-warm", name: "Maya Co-Host", role: "guest", f0: 196.0, formants: [850.0, 1220.0, 2810.0], seed: 0x22b2 },
    VoiceSpec { id: "analyst-uk", name: "Devon Analyst", role: "guest", f0: 126.0, formants: [660.0, 1720.0, 2410.0], seed: 0x33c3 },
    VoiceSpec { id: "educator-clear", name: "Priya Educator", role: "narrator", f0: 172.0, formants: [800.0, 1320.0, 2650.0], seed: 0x44d4 },
    VoiceSpec { id: "researcher-calm", name: "Dr. Morgan Researcher", role: "guest", f0: 104.0, formants: [700.0, 1180.0, 2500.0], seed: 0x55e5 },
    VoiceSpec { id: "storyteller-lively", name: "Jordan Storyteller", role: "guest", f0: 212.0, formants: [900.0, 1450.0, 2950.0], seed: 0x66f6 },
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

/// Writable cache directory for fallback model downloads, voice references and
/// preview samples. Bundled model weights may live in a read-only directory.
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
    dir.join("previews").join(format!("{voice_id}.wav"))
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

fn ensure_voice_references(dir: &Path) -> Result<(), String> {
    for spec in &VOICE_SPECS {
        ensure_voice_reference(dir, spec)?;
    }
    Ok(())
}

fn prepare_model_paths(cache_dir: &Path, weights_dir: PathBuf) -> Result<ModelPaths, String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    ensure_voice_references(cache_dir)?;
    Ok(ModelPaths {
        weights_dir,
        cache_dir: cache_dir.to_path_buf(),
    })
}

/// Ensures weights and writable cache artifacts are ready.
///
/// Bundled read-only weights are preferred and require zero network calls;
/// unbundled development builds download missing files into the writable
/// cache while emitting `podcast-tts-progress`. Voice references are always
/// written to the writable cache, never to a bundled weights directory.
fn ensure_model(app: &tauri::AppHandle) -> Result<ModelPaths, String> {
    let cache_dir = cache_dir(app)?;
    if let Some(weights_dir) = resolve_ready_weights_dir(app) {
        return prepare_model_paths(&cache_dir, weights_dir);
    }
    std::fs::create_dir_all(&cache_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    ensure_voice_references(&cache_dir)?;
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

/// Encodes mono f32 PCM to MP3 via the available/bundled ffmpeg binary.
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
        .args(["-codec:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"])
        .arg(&mp3_path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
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
// Voice reference synthesis and ONNX engine.
// ---------------------------------------------------------------------------

fn synthesize_voice_reference(spec: &VoiceSpec, sample_rate: u32) -> Vec<f32> {
    let duration = 2.0f32;
    let frames = (duration * sample_rate as f32) as usize;
    let mut samples = Vec::with_capacity(frames);
    let mut phase = (spec.seed % 97) as f32 * 0.013;
    let mut rng = SmallRng::new(spec.seed);
    let syllables = 3.0f32;
    for index in 0..frames {
        let t = index as f32 / sample_rate as f32;
        let vibrato = 1.0 + 0.015 * (2.0 * std::f32::consts::PI * 5.1 * t).sin();
        let f0 = spec.f0 * vibrato;
        phase += 2.0 * std::f32::consts::PI * f0 / sample_rate as f32;
        let mut sample = 0.0f32;
        for harmonic in 1..=24u32 {
            let freq = harmonic as f32 * f0;
            let mut gain = 0.0f32;
            for (index, formant) in spec.formants.iter().enumerate() {
                let bandwidth = 90.0 + index as f32 * 40.0;
                let diff = (freq - formant) / bandwidth;
                gain += (-0.5 * diff * diff).exp() / (harmonic as f32).sqrt();
            }
            sample += gain * (harmonic as f32 * phase).sin();
        }
        let syllable_phase = (t * syllables / duration).fract();
        let envelope = (syllable_phase * std::f32::consts::PI).sin().powf(0.35);
        let edge = (t / 0.05).min(1.0) * ((duration - t) / 0.08).clamp(0.0, 1.0);
        let noise = (rng.next_f32() - 0.5) * 0.02;
        samples.push((sample * envelope * edge * 0.35 + noise * edge).clamp(-0.9, 0.9));
    }
    samples
}

fn ensure_voice_reference(dir: &Path, spec: &VoiceSpec) -> Result<PathBuf, String> {
    let voices_dir = dir.join("voices");
    std::fs::create_dir_all(&voices_dir).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let path = voices_dir.join(format!("{}.wav", spec.id));
    if std::fs::metadata(&path).map(|meta| meta.len() > 44).unwrap_or(false) {
        return Ok(path);
    }
    let samples = synthesize_voice_reference(spec, SAMPLE_RATE);
    let bytes = wav_bytes(&samples, SAMPLE_RATE);
    let mut temp = tempfile::NamedTempFile::new_in(&voices_dir)
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    use std::io::Write;
    temp.write_all(&bytes)
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    if std::fs::symlink_metadata(&path).is_ok() {
        let _ = std::fs::remove_file(&path);
    }
    temp.persist(&path)
        .map_err(|e| format!("STORAGE_ERROR: {}", e.error))?;
    Ok(path)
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

struct ChatterboxEngine {
    cache_dir: PathBuf,
    embed_tokens: Session,
    speech_encoder: Session,
    language_model: Session,
    conditional_decoder: Session,
    tokenizer: Tokenizer,
    inference: Mutex<()>,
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
    fn load(weights_dir: &Path, cache_dir: &Path) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        initialize_runtime()?;
        let tokenizer = Tokenizer::from_file(weights_dir.join("tokenizer.json"))
            .map_err(|e| format!("MODEL_INVALID: tokenizer: {e}"))?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() / 2)
            .unwrap_or(2)
            .clamp(1, 4);
        Ok(Self {
            cache_dir: cache_dir.to_path_buf(),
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
            inference: Mutex::new(()),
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

    fn synthesize(
        &self,
        voice: &VoiceSpec,
        text: &str,
        max_new_tokens: usize,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Vec<f32>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let _lease = self
            .inference
            .lock()
            .map_err(|_| "inference lock poisoned".to_string())?;
        check()?;
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| format!("tokenizer encode failed: {e}"))?;
        let text_ids = prompt_text_ids(encoding.get_ids());
        if text_ids.len() <= 2 {
            return Err("tokenizer produced no input tokens".into());
        }
        let reference_wav = ensure_voice_reference(&self.cache_dir, voice)?;
        let reference_bytes = std::fs::read(&reference_wav).map_err(|e| e.to_string())?;
        let reference = decode_wav_mono(&reference_bytes, SAMPLE_RATE)?;
        let reference_array = Array2::from_shape_vec((1, reference.len()), reference)
            .map_err(|e| format!("reference audio shape: {e}"))?;
        let speech_outputs = self
            .speech_encoder
            .run(
                ort::inputs![
                    "audio_values" => Value::from_array(reference_array)?
                ]
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("speech_encoder inference failed: {e}"))?;
        let audio_features = output_tensor_f32(&speech_outputs, "audio_features", 0)?;
        let audio_tokens = output_tensor_i64(&speech_outputs, "audio_tokens", 1)?;
        let speaker_embeddings = output_tensor_f32(&speech_outputs, "speaker_embeddings", 2)?;
        let speaker_features = output_tensor_f32(&speech_outputs, "speaker_features", 3)?;
        drop(speech_outputs);

        let text_embeds = self.embed_text(&text_ids)?;
        let mut embeds = ndarray::concatenate(
            Axis(1),
            &[audio_features.view(), text_embeds.view()],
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
        let mut cache: HashMap<String, ArrayD<f32>> = cache_names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    Array4::<f32>::zeros((1, KV_HEADS, 0, KV_DIM)).into_dyn(),
                )
            })
            .collect();
        let mut history: Vec<i64> = vec![START_SPEECH_TOKEN];
        let mut generated: Vec<i64> = Vec::new();
        let mut reached_eos = false;
        let mut rng = SmallRng::new(voice.seed ^ 0x9e37_79b9_7f4a_7c15);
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
                    .get(name)
                    .ok_or_else(|| format!("KV cache entry {name} missing"))?;
                inputs.push((
                    name.clone(),
                    Value::from_array(tensor.clone())
                        .map_err(|e| e.to_string())?
                        .into(),
                ));
            }
            let outputs = self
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
            let mut next_cache: HashMap<String, ArrayD<f32>> =
                HashMap::with_capacity(cache_names.len());
            for name in &cache_names {
                let present_name = name.replacen("past_key_values.", "present.", 1);
                let value = outputs
                    .get(present_name.as_str())
                    .ok_or_else(|| format!("KV cache output {present_name} missing"))?;
                let tensor = value
                    .try_extract_tensor::<f32>()
                    .map_err(|e| format!("KV cache output {present_name}: {e}"))?
                    .to_owned();
                next_cache.insert(name.clone(), tensor);
            }
            drop(outputs);
            cache = next_cache;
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
        let audio_tokens_2d = audio_tokens
            .into_dimensionality::<Ix2>()
            .map_err(|e| format!("audio_tokens shape: {e}"))?;
        let mut speech_tokens: Vec<i64> = audio_tokens_2d.iter().copied().collect();
        speech_tokens.extend(generated.iter().copied());
        speech_tokens.extend([SILENCE_TOKEN; 3]);
        let speech_array = Array2::from_shape_vec((1, speech_tokens.len()), speech_tokens)
            .map_err(|e| format!("speech token shape: {e}"))?;
        let decoder_outputs = self
            .conditional_decoder
            .run(
                ort::inputs![
                    "speech_tokens" => Value::from_array(speech_array)?,
                    "speaker_embeddings" => Value::from_array(speaker_embeddings)?,
                    "speaker_features" => Value::from_array(speaker_features)?,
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
        Ok(samples)
    }
}

fn ensure_engine(app: &tauri::AppHandle) -> Result<Arc<ChatterboxEngine>, String> {
    let paths = ensure_model(app)?;
    let cell = ENGINE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock() {
        if let Some((cached_paths, engine)) = guard.as_ref() {
            if cached_paths == &paths {
                return Ok(engine.clone());
            }
        }
    }
    let engine = Arc::new(ChatterboxEngine::load(
        &paths.weights_dir,
        &paths.cache_dir,
    )?);
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((paths, engine.clone()));
    }
    Ok(engine)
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
    let engine = ensure_engine(app).map_err(|error| format!("TTS_NOT_READY: {error}"))?;
    let sample_text = format!(
        "Hi, I'm {}. This is how I sound on your podcast.",
        voice.name
    );
    let samples = engine
        .synthesize(&voice, &sample_text, 128, &|| Ok(()))
        .map_err(|error| format!("TTS_FAILED: {error}"))?;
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
                let mut rendered: Vec<Vec<f32>> = Vec::with_capacity(total);
                let mut pauses: Vec<u32> = Vec::with_capacity(total);
                for (index, segment) in script.segments.iter().enumerate() {
                    check(&app, &scope).map_err(map_job_error)?;
                    job.check().map_err(map_job_error)?;
                    let voice = voice_map.get(&segment.speaker_id).ok_or_else(|| {
                        format!(
                            "INVALID_INPUT: Missing voice mapping for speaker '{}'",
                            segment.speaker_id
                        )
                    })?;
                    let stage = format!(
                        "Synthesizing podcast segment {} of {}",
                        index + 1,
                        total
                    );
                    emit(
                        0.02 + 0.88 * (index as f64 / total.max(1) as f64),
                        &stage,
                        index + 1,
                        total,
                        job,
                    );
                    let max_tokens = ((segment.text.chars().count() as f32) * 5.0 + 80.0)
                        .clamp(96.0, 720.0) as usize;
                    let samples = engine
                        .synthesize(voice, &segment.text, max_tokens, &|| {
                            check(&app, &scope).map_err(map_job_error)?;
                            job.check().map_err(map_job_error)
                        })
                        .map_err(|error| {
                            if error == "Operation cancelled"
                                || error.starts_with("VAULT_CHANGED:")
                            {
                                error
                            } else {
                                format!("GENERATION_FAILED: {error}")
                            }
                        })?;
                    rendered.push(samples);
                    pauses.push(segment.pause_ms.unwrap_or(DEFAULT_PAUSE_MS));
                    emit(
                        0.02 + 0.88 * ((index + 1) as f64 / total.max(1) as f64),
                        &format!(
                            "Synthesized podcast segment {} of {}",
                            index + 1,
                            total
                        ),
                        index + 1,
                        total,
                        job,
                    );
                }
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
                let duration_sec = audio.len() as f64 / SAMPLE_RATE as f64;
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
        let prompt = artifacts::prompt("podcast").unwrap();
        assert!(prompt.contains("\"segments\""));
        assert!(prompt.contains("\"speakers\""));
        assert!(!prompt.contains("existing podcast profiles"));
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
    fn voice_references_write_only_to_writable_cache_not_readonly_weights() {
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

        for spec in &VOICE_SPECS {
            let wav = cache.join("voices").join(format!("{}.wav", spec.id));
            assert!(wav.is_file(), "missing voice reference {}", wav.display());
            assert!(std::fs::metadata(&wav).unwrap().len() > 44);
        }
        let after: Vec<_> = std::fs::read_dir(&weights)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(before, after, "weights directory must stay untouched");
        assert!(!weights.join("voices").exists());
        assert!(!weights.join("previews").exists());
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

    /// Real-model smoke test. Run with:
    /// `PRISM_CHATTERBOX_DIR=/path/to/chatterbox-nano cargo test test_real_chatterbox_nano_load_and_synthesize -- --ignored --nocapture`
    ///
    /// Skipped (not failed) when the weights directory is not configured so the
    /// normal test suite stays offline and weight-free.
    #[test]
    #[ignore = "requires PRISM_CHATTERBOX_DIR pointing at the Chatterbox-Nano ONNX files"]
    fn test_real_chatterbox_nano_load_and_synthesize() {
        let Some(weights_dir) = std::env::var_os("PRISM_CHATTERBOX_DIR")
            .map(PathBuf::from)
            .filter(|dir| !dir.as_os_str().is_empty())
        else {
            eprintln!(
                "PRISM_CHATTERBOX_DIR is not set; skipping Chatterbox-Nano synthesis test"
            );
            return;
        };
        assert!(
            model_ready(&weights_dir),
            "PRISM_CHATTERBOX_DIR is missing expected Chatterbox-Nano files: {}",
            weights_dir.display()
        );
        init_runtime_for_real_model_test();
        let cache = tempfile::tempdir().expect("create writable TTS cache directory");
        let engine = ChatterboxEngine::load(&weights_dir, cache.path())
            .expect("load Chatterbox-Nano ONNX graphs");
        let voice = voice_spec("narrator-us").expect("built-in narrator voice");
        let samples = engine
            .synthesize(&voice, "Hello from Prism.", 128, &|| Ok(()))
            .expect("synthesize speech with Chatterbox-Nano");
        assert!(!samples.is_empty(), "synthesis returned no audio samples");
        assert!(
            samples.iter().all(|sample| sample.is_finite()),
            "synthesis returned non-finite PCM samples"
        );
        let peak = samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0f32, f32::max);
        let rms = (samples.iter().map(|sample| sample * sample).sum::<f32>()
            / samples.len() as f32)
            .sqrt();
        println!(
            "Chatterbox-Nano synthesized {} samples ({:.2}s @ {} Hz), peak={peak:.4}, rms={rms:.4}",
            samples.len(),
            samples.len() as f64 / SAMPLE_RATE as f64,
            SAMPLE_RATE
        );
        assert!(
            peak > 0.0 && rms > 1e-4,
            "synthesis produced silence (peak={peak}, rms={rms})"
        );
    }
}

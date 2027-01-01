//! Shared EmbeddingGemma 300M q8 local embedder.
//!
//! This is the single EmbeddingGemma instance in Prism: both the structure
//! layer (semantic split / generated headings) and the embedding engine
//! (LinkHub, semantic search, RAG) load the model through [`load`], which
//! keeps one verified ONNX session in a process-wide cache.
//!
//! The ONNX graph and its external weight file are downloaded once into the
//! app cache, verified by size and SHA-256, and then executed fully offline.
//! Execution uses the pinned ONNX Runtime 1.23.2 that the rest of the app
//! already links.
//!
//! The model is only ever used to produce embeddings. It never generates note
//! text.

use ndarray::Array;
use ort::{GraphOptimizationLevel, Session, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::Manager;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

/// Provenance/statistics name (matches `stats.embeddingModel`).
pub const MODEL_NAME: &str = "embeddinggemma-300m-q8";
/// Wire-facing model identifier (matches `get_embedding_model_status` and
/// `get_structure_model_status`).
pub const MODEL_ID: &str = "embeddinggemma-300m";
/// SQLite embedding provenance signature. Bumping the trailing `:vN` marks a
/// model/index upgrade: rows from older signatures are detected on load and
/// re-indexed in the background without touching notes.
pub const MODEL_SIGNATURE: &str = "embeddinggemma-300m:v3-chunk-avg";
pub const DIMENSIONS: usize = 768;
pub const CONTEXT_TOKENS: u32 = 2_048;
pub const MEMORY_LIMIT_MB: u64 = 2_048;
/// ONNX threads unless the "Embedding threads" setting says otherwise.
pub const THREADS: u16 = 1;

const MODEL_DIR: &str = "embeddinggemma";
const REVISION: &str = "5090578d9565bb06545b4552f76e6bc2c93e4a66";
const BASE_URL: &str =
    "https://huggingface.co/onnx-community/embeddinggemma-300m-ONNX/resolve/5090578d9565bb06545b4552f76e6bc2c93e4a66/";
const GRAPH: &str = "model_quantized.onnx";
const DATA: &str = "model_quantized.onnx_data";
const TOKENIZER: &str = "tokenizer.json";
/// EmbeddingGemma task prompts.
const PROMPT_SIMILARITY: &str = "task: sentence similarity | query: ";
const PROMPT_SEARCH: &str = "task: search result | query: ";
const MAX_TOKENS: usize = CONTEXT_TOKENS as usize;
const BATCH: usize = 8;
const VERIFIED_MARKER: &str = ".verified";

static DOWNLOADING: AtomicBool = AtomicBool::new(false);

struct FileSpec {
    file: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

// Pinned LFS object ids for `onnx-community/embeddinggemma-300m-ONNX`.
const FILES: [FileSpec; 3] = [
    FileSpec {
        file: GRAPH,
        url: "onnx/model_quantized.onnx",
        size: 567_874,
        sha256: "172efde319fe1542dc41f31be6154910b05b78f7a861c265c4600eec906bd6d8",
    },
    FileSpec {
        file: DATA,
        url: "onnx/model_quantized.onnx_data",
        size: 308_890_624,
        sha256: "705626e28e4c23c82ade34566b4197d97f534c12275fa406dfb71e9937d388c0",
    },
    FileSpec {
        file: TOKENIZER,
        url: "tokenizer.json",
        size: 20_323_312,
        sha256: "4dda02faaf32bc91031dc8c88457ac272b00c1016cc679757d1c441b248b9c47",
    },
];

/// Loaded graph + tokenizer, cached for the lifetime of the process.
pub struct GemmaEmbedder {
    threads: usize,
    session: Session,
    tokenizer: Tokenizer,
    inference: Mutex<()>,
}

static CACHE: OnceLock<Mutex<Option<Arc<GemmaEmbedder>>>> = OnceLock::new();

fn cache() -> &'static Mutex<Option<Arc<GemmaEmbedder>>> {
    CACHE.get_or_init(|| Mutex::new(None))
}

/// The thread count for a setting: at least one, at most eight and never more
/// than the machine has cores.
pub fn threads_for(setting: usize, cores: usize) -> usize {
    setting.clamp(1, cores.clamp(1, 8))
}

#[cfg(windows)]
pub fn physical_cores() -> usize {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformation, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION as Info,
    };
    let mut bytes = 0u32;
    // SAFETY: a null buffer only asks for the size.
    unsafe { GetLogicalProcessorInformation(std::ptr::null_mut(), &mut bytes) };
    // SAFETY: the structure is plain data.
    let mut entries: Vec<Info> =
        vec![unsafe { std::mem::zeroed() }; bytes as usize / std::mem::size_of::<Info>()];
    // SAFETY: `entries` holds `bytes` bytes.
    let filled = unsafe { GetLogicalProcessorInformation(entries.as_mut_ptr(), &mut bytes) };
    let cores = entries
        .iter()
        .filter(|entry| entry.Relationship == RelationProcessorCore)
        .count();
    if filled != 0 && cores > 0 {
        cores
    } else {
        std::thread::available_parallelism().map_or(1, usize::from)
    }
}

/// Logical processors: elsewhere there is no simple count of the physical ones.
#[cfg(not(windows))]
pub fn physical_cores() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Returns the cached embedder, loading it on first use. Transient load
/// failures are not memoized: the next command retries and can recover after
/// a partial download or a temporarily unavailable runtime.
pub fn load(app: &tauri::AppHandle) -> Result<Arc<GemmaEmbedder>, String> {
    if let Some(existing) = cache()
        .lock()
        .map_err(|_| "EmbeddingGemma cache is unavailable".to_string())?
        .clone()
    {
        return Ok(existing);
    }
    // Two callers must not each build a session.
    static LOADING: Mutex<()> = Mutex::new(());
    let _loading = LOADING.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = cache().lock().ok().and_then(|slot| slot.clone()) {
        return Ok(existing);
    }
    let embedder = Arc::new(GemmaEmbedder::load(app)?);
    if let Ok(mut guard) = cache().lock() {
        *guard = Some(embedder.clone());
    }
    Ok(embedder)
}

/// Frees the cached model once nothing else holds it; `load` brings it back.
pub fn unload() {
    if let Ok(mut guard) = cache().lock() {
        if guard.as_ref().is_some_and(|model| Arc::strong_count(model) == 1) {
            *guard = None;
        }
    }
}

/// Drops a model loaded with another thread count; the next use loads it anew.
/// Whoever is using it now finishes with it.
pub fn discard_unless_threads(threads: usize) {
    if let Ok(mut guard) = cache().lock() {
        if guard.as_ref().is_some_and(|model| model.threads != threads) {
            *guard = None;
        }
    }
}

fn env_dir() -> Option<PathBuf> {
    std::env::var_os("PRISM_GEMMA_MODEL_DIR").map(PathBuf::from)
}

fn app_cache_model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join(MODEL_DIR))
}

/// Resolves the writable cache directory (or the env override) without
/// creating it or downloading anything.
pub fn cache_model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env_dir() {
        return Ok(dir);
    }
    app_cache_model_dir(app)
}

/// Candidate read-only locations for bundled EmbeddingGemma weights.
fn bundled_weights_candidates(app: &tauri::AppHandle) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(resource_dir) = app.path().resource_dir() {
        candidates.push(resource_dir.join("resources/models/embeddinggemma"));
        candidates.push(resource_dir.join("models/embeddinggemma"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("resources/models/embeddinggemma"));
        }
    }
    candidates
}

fn files_present(dir: &Path, specs: &[FileSpec]) -> bool {
    specs.iter().all(|spec| {
        std::fs::metadata(dir.join(spec.file))
            .map(|meta| meta.is_file() && meta.len() == spec.size)
            .unwrap_or(false)
    })
}

/// True when every pinned EmbeddingGemma file exists in `dir` with the exact
/// expected byte size. Bundled resources are checked by size only: CI verifies
/// SHA-256 at build time and the bundled resource directory is read-only.
pub(crate) fn bundled_files_present(dir: &Path) -> bool {
    files_present(dir, &FILES)
}

fn bundled_model_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    bundled_weights_candidates(app)
        .into_iter()
        .find(|dir| bundled_files_present(dir))
}

/// Resolves the model directory in priority order: env override, bundled
/// read-only resources (size-checked), then the writable app cache
/// (downloaded on first use in unbundled builds only).
pub fn model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env_dir() {
        return Ok(dir);
    }
    if let Some(dir) = bundled_model_dir(app) {
        return Ok(dir);
    }
    let dir = cache_model_dir(app)?;
    ensure_downloaded(&dir)?;
    Ok(dir)
}

/// Read-only model state for status commands. Never downloads or loads.
pub struct ModelAvailability {
    pub state: &'static str,
    pub path: Option<String>,
    /// Where the model resolved from: `"env"`, `"bundled"`, or `"cache"`.
    pub source: &'static str,
    pub message: String,
}

struct DownloadGuard;
impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

/// Inspects the shared model sources without creating files, downloading, or
/// loading the ONNX session. Used by both model-status commands and loading.
pub fn availability(app: &tauri::AppHandle) -> Result<ModelAvailability, String> {
    let env = env_dir();
    let bundled = bundled_weights_candidates(app);
    let cache = app_cache_model_dir(app)?;
    availability_from(
        env.as_deref(),
        &bundled,
        &cache,
        DOWNLOADING.load(Ordering::SeqCst),
        &FILES,
    )
}

fn availability_from(
    env: Option<&Path>,
    bundled: &[PathBuf],
    cache: &Path,
    downloading: bool,
    specs: &[FileSpec],
) -> Result<ModelAvailability, String> {
    if let Some(dir) = env {
        return inspect_dir(dir, "env", specs);
    }
    if downloading {
        return Ok(ModelAvailability {
            state: "downloading",
            path: Some(cache.to_string_lossy().to_string()),
            source: "cache",
            message: "Downloading EmbeddingGemma 300M model…".into(),
        });
    }
    if let Some(dir) = bundled.iter().find(|dir| files_present(dir, specs)) {
        return Ok(ModelAvailability {
            state: "ready",
            path: Some(dir.to_string_lossy().to_string()),
            source: "bundled",
            message: "Semantic boundary segmentation model is ready.".into(),
        });
    }
    inspect_dir(cache, "cache", specs)
}

fn inspect_dir(
    dir: &Path,
    source: &'static str,
    specs: &[FileSpec],
) -> Result<ModelAvailability, String> {
    if !dir.is_dir() {
        return Ok(ModelAvailability {
            state: "missing",
            path: None,
            source,
            message: "EmbeddingGemma 300M is not downloaded yet. It downloads automatically on first semantic use.".into(),
        });
    }
    let path = Some(dir.to_string_lossy().to_string());
    let marker_ok = marker_matches(dir);
    let mut existing = 0usize;
    let mut wrong_size = 0usize;
    let mut missing = 0usize;
    for spec in specs {
        let file = dir.join(spec.file);
        match std::fs::metadata(&file) {
            Ok(meta) => {
                existing += 1;
                if meta.len() != spec.size {
                    wrong_size += 1;
                }
            }
            Err(_) => missing += 1,
        }
    }
    if existing == 0 {
        return Ok(ModelAvailability {
            state: "missing",
            path: None,
            source,
            message: "EmbeddingGemma 300M is not downloaded yet. It downloads automatically on first semantic use.".into(),
        });
    }
    if wrong_size > 0 {
        return Ok(ModelAvailability {
            state: "invalid",
            path,
            source,
            message: "EmbeddingGemma 300M model files failed size verification; they will be re-downloaded on next semantic use.".into(),
        });
    }
    if missing > 0 {
        return Ok(ModelAvailability {
            state: "missing",
            path,
            source,
            message: "EmbeddingGemma 300M download is incomplete; it resumes on first semantic use.".into(),
        });
    }
    if marker_ok {
        return Ok(ModelAvailability {
            state: "ready",
            path,
            source,
            message: "Semantic boundary segmentation model is ready.".into(),
        });
    }
    let mut invalid = false;
    for spec in specs {
        match cached_hash_ok(dir, spec) {
            Ok(true) => {}
            Ok(false) => {
                invalid = true;
                break;
            }
            Err(error) => return Err(error),
        }
    }
    if invalid {
        return Ok(ModelAvailability {
            state: "invalid",
            path,
            source,
            message: "EmbeddingGemma 300M model files failed checksum verification; they will be re-downloaded on next semantic use.".into(),
        });
    }
    Ok(ModelAvailability {
        state: "ready",
        path,
        source,
        message: "Semantic boundary segmentation model is ready.".into(),
    })
}

fn marker_matches(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(VERIFIED_MARKER))
        .map(|text| text.trim() == REVISION)
        .unwrap_or(false)
}

fn write_marker(dir: &Path) {
    let _ = std::fs::write(dir.join(VERIFIED_MARKER), REVISION);
}

fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path).map_err(|e| format!("PERSISTENCE: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify_file(dir: &Path, spec: &FileSpec, check_hash: bool) -> Result<bool, String> {
    let path = dir.join(spec.file);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(_) => return Ok(false),
    };
    if meta.len() != spec.size {
        return Ok(false);
    }
    if check_hash {
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(spec.sha256) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Caches hash verification by path + size + mtime so status polling does not
/// re-hash the 309 MB weights on every call.
fn cached_hash_ok(dir: &Path, spec: &FileSpec) -> Result<bool, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, u64, bool)>>> = OnceLock::new();
    let path = dir.join(spec.file);
    let meta = std::fs::metadata(&path).map_err(|e| format!("PERSISTENCE: {e}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let key = path.to_string_lossy().to_string();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((len, stamp, ok)) = guard.get(&key).copied() {
            if len == meta.len() && stamp == mtime {
                return Ok(ok);
            }
        }
    }
    let actual = sha256_file(&path)?;
    let ok = actual.eq_ignore_ascii_case(spec.sha256);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, (meta.len(), mtime, ok));
    }
    Ok(ok)
}

fn ensure_downloaded(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("PERSISTENCE: {e}"))?;
    DOWNLOADING.store(true, Ordering::SeqCst);
    let _guard = DownloadGuard;
    let marker_ok = marker_matches(dir);
    for spec in &FILES {
        // If the revision marker is intact a prior pass already hashed every
        // file; then a size check is enough. Without the marker, re-verify the
        // full SHA-256 before trusting an existing file.
        if marker_ok {
            if verify_file(dir, spec, false)? {
                continue;
            }
        } else if verify_file(dir, spec, true)? {
            continue;
        }
        let path = dir.join(spec.file);
        download(dir, spec, &path)?;
        if !verify_file(dir, spec, true)? {
            let _ = std::fs::remove_file(&path);
            return Err(format!(
                "MODEL_INVALID: downloaded {} failed size/SHA-256 verification",
                spec.file
            ));
        }
    }
    write_marker(dir);
    Ok(())
}

fn download(dir: &Path, spec: &FileSpec, destination: &Path) -> Result<(), String> {
    let url = format!("{BASE_URL}{}", spec.url);
    println!(
        "[structure] downloading EmbeddingGemma {url} ({} MB)",
        spec.size / (1024 * 1024)
    );
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(1_800))
        .build()
        .map_err(|e| format!("MODEL_UNAVAILABLE: {e}"))?;
    let mut response = client
        .get(&url)
        .send()
        .map_err(|e| format!("MODEL_UNAVAILABLE: failed to download EmbeddingGemma: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "MODEL_UNAVAILABLE: EmbeddingGemma download returned HTTP {}",
            response.status()
        ));
    }
    // Write to a temp file in the same directory, then rename atomically so an
    // interrupted download never leaves a truncated model in place.
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("PERSISTENCE: {e}"))?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|e| format!("MODEL_UNAVAILABLE: download interrupted: {e}"))?;
        if read == 0 {
            break;
        }
        temp.write_all(&buffer[..read])
            .map_err(|e| format!("PERSISTENCE: {e}"))?;
    }
    temp.flush().map_err(|e| format!("PERSISTENCE: {e}"))?;
    // `persist` replaces atomically on Unix but refuses an existing target on
    // some Windows configurations; the file only gets here when it is missing
    // or failed verification, so removing the stale copy is safe.
    if std::fs::symlink_metadata(destination).is_ok() {
        std::fs::remove_file(destination).map_err(|e| format!("PERSISTENCE: {e}"))?;
    }
    temp.persist(destination)
        .map_err(|e| format!("PERSISTENCE: could not place model file: {}", e.error))?;
    Ok(())
}

fn l2_normalize(vector: &mut [f32]) {
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > f32::EPSILON && norm.is_finite() {
        for value in vector.iter_mut() {
            *value /= norm;
        }
    }
}

/// Re-export of the shared L2-normalized mean-pooling helper so both the
/// structure layer and embedding engine can use the same implementation.
pub use crate::engine::embeddings::mean_pool_l2_normalized;

/// Builds the document/block embedding input EmbeddingGemma expects:
/// `title: {note_title} > {heading_breadcrumb} | text: {block_text}`
/// (or `title: none | text: ...` when there is no title/heading).
///
/// A leading heading equal to the note title (the note's H1) is dropped from
/// the breadcrumb so a chunk never emits `title: X > X > Section`.
pub fn document_input(title: &str, heading_path: &[String], text: &str) -> String {
    let title = title.trim();
    let mut parts: Vec<&str> = heading_path
        .iter()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect();
    if !title.is_empty() {
        while parts
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(title))
        {
            parts.remove(0);
        }
    }
    let heading = parts.join(" > ");
    let label = match (title.is_empty(), heading.is_empty()) {
        (false, false) => format!("{title} > {heading}"),
        (false, true) => title.to_string(),
        (true, false) => heading,
        (true, true) => "none".to_string(),
    };
    format!("title: {label} | text: {text}")
}

pub fn search_input(query: &str) -> String {
    format!("{PROMPT_SEARCH}{query}")
}

pub fn similarity_input(text: &str) -> String {
    format!("{PROMPT_SIMILARITY}{text}")
}

impl GemmaEmbedder {
    fn load(app: &tauri::AppHandle) -> Result<Self, String> {
        // The bundled ONNX Runtime has to be loaded before ort dereferences it.
        #[cfg(target_os = "windows")]
        crate::engine::embeddings::initialize_windows_runtime()?;
        let setting = crate::config::load_runtime_config(app)
            .unwrap_or_default()
            .linking
            .embedding_threads;
        Self::load_with(&model_dir(app)?, threads_for(setting, physical_cores()))
    }

    #[cfg(test)]
    pub(crate) fn load_at(dir: &Path) -> Result<Self, String> {
        Self::load_with(dir, THREADS as usize)
    }

    fn load_with(dir: &Path, threads: usize) -> Result<Self, String> {
        let dir = dir.to_path_buf();
        let graph = dir.join(GRAPH);
        if !graph.is_file() {
            return Err(format!("MODEL_UNAVAILABLE: {} is missing", graph.display()));
        }
        let mut tokenizer = Tokenizer::from_file(dir.join(TOKENIZER))
            .map_err(|e| format!("MODEL_INVALID: tokenizer: {e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: MAX_TOKENS,
                ..Default::default()
            }))
            .map_err(|e| format!("MODEL_INVALID: tokenizer truncation: {e}"))?;
        tokenizer.with_padding(Some(PaddingParams {
            pad_id: 0,
            pad_token: "<pad>".into(),
            ..Default::default()
        }));

        // The CPU arena keeps the largest run's buffers for the life of the
        // session (1.2 GB private memory against 0.1 GB without it, with
        // identical vectors). Memory patterns only plan that arena.
        let session = Session::builder()
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX session: {e}"))?
            .with_execution_providers([ort::CPUExecutionProvider::default().build()])
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX CPU provider: {e}"))?
            .with_memory_pattern(false)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX memory pattern: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX optimization: {e}"))?
            .with_intra_threads(threads)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX intra-op threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX inter-op threads: {e}"))?
            .commit_from_file(&graph)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX commit_from_file: {e}"))?;

        Ok(GemmaEmbedder {
            threads,
            session,
            tokenizer,
            inference: Mutex::new(()),
        })
    }

    /// Runs one inference batch over already-prefixed texts. The ONNX session
    /// is serialized inside the process so search, LinkHub, and the semantic
    /// splitter never run concurrent inference on the shared model.
    fn embed_batch_prefixed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let _lease = self
            .inference
            .lock()
            .map_err(|_| "EmbeddingGemma inference lock is unavailable".to_string())?;
        let encodings = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
            .map_err(|e| format!("MODEL_INVALID: tokenizer encode: {e}"))?;
        if encodings.is_empty() {
            return Ok(Vec::new());
        }
        let batch = encodings.len();
        let length = encodings[0].len();
        if encodings.iter().any(|encoding| encoding.len() != length) {
            return Err("MODEL_INVALID: batch padding failed".into());
        }
        let mut ids = Vec::with_capacity(batch * length);
        let mut mask = Vec::with_capacity(batch * length);
        for encoding in &encodings {
            ids.extend(encoding.get_ids().iter().map(|value| *value as i64));
            mask.extend(
                encoding
                    .get_attention_mask()
                    .iter()
                    .map(|value| *value as i64),
            );
        }
        let ids = Array::from_shape_vec((batch, length), ids)
            .map_err(|e| format!("INTERNAL: input_ids shape: {e}"))?;
        let mask = Array::from_shape_vec((batch, length), mask)
            .map_err(|e| format!("INTERNAL: attention_mask shape: {e}"))?;
        let inputs = ort::inputs![
            "input_ids" => Value::from_array(ids)?,
            "attention_mask" => Value::from_array(mask)?,
        ]
        .map_err(|e| format!("MODEL_INVALID: ONNX inputs: {e}"))?;
        let outputs = self
            .session
            .run(inputs)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX inference: {e}"))?;
        let tensor = outputs["sentence_embedding"]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("MODEL_INVALID: sentence_embedding output: {e}"))?;
        let dim = tensor
            .shape()
            .last()
            .copied()
            .ok_or("MODEL_INVALID: empty sentence_embedding output")?;
        let mut out = Vec::with_capacity(batch);
        for row in 0..batch {
            let mut vector: Vec<f32> = tensor
                .slice(ndarray::s![row as isize, ..])
                .iter()
                .copied()
                .collect();
            if vector.len() != dim {
                return Err("MODEL_INVALID: ragged embedding output".into());
            }
            l2_normalize(&mut vector);
            out.push(vector);
        }
        Ok(out)
    }

    /// Embeds texts that are already formatted with their task prompt.
    pub fn embed_prefixed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(BATCH) {
            out.extend(self.embed_batch_prefixed(chunk)?);
        }
        Ok(out)
    }

    /// Document/block indexing embeddings (title + heading breadcrumb prefix).
    pub fn embed_documents(
        &self,
        title: &str,
        heading_path: &[String],
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        let inputs: Vec<String> = texts
            .iter()
            .map(|text| document_input(title, heading_path, text))
            .collect();
        self.embed_prefixed(&inputs)
    }

    /// Search queries (`search_text`, `search_blocks`).
    pub fn embed_search_queries(&self, queries: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let inputs: Vec<String> = queries.iter().map(|q| search_input(q)).collect();
        self.embed_prefixed(&inputs)
    }

    /// Sentence/note/topic similarity queries.
    pub fn embed_similarity_queries(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let inputs: Vec<String> = texts.iter().map(|t| similarity_input(t)).collect();
        self.embed_prefixed(&inputs)
    }

}

struct EmbedderShim(Arc<GemmaEmbedder>);

impl super::semantic::Embedder for EmbedderShim {
    fn name(&self) -> &'static str {
        MODEL_NAME
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.0.embed_similarity_queries(texts)
    }
}

/// Loads EmbeddingGemma and returns it as a boxed [`super::semantic::Embedder`].
pub fn embedder(app: &tauri::AppHandle) -> Result<Box<dyn super::semantic::Embedder>, String> {
    let loaded = load(app)?;
    Ok(Box::new(EmbedderShim(loaded)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        dot / (na * nb)
    }

    #[test]
    fn embedded_file_specs_match_the_manifest() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources/models/embeddinggemma.json");
        let text = std::fs::read_to_string(&path).expect("read embeddinggemma.json");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse manifest");
        assert_eq!(value["revision"].as_str(), Some(REVISION));
        let files = value["files"].as_array().expect("manifest files");
        for spec in &FILES {
            let entry = files
                .iter()
                .find(|entry| entry["file"].as_str() == Some(spec.file))
                .unwrap_or_else(|| panic!("manifest missing {}", spec.file));
            assert_eq!(entry["size"].as_u64(), Some(spec.size));
            assert_eq!(entry["sha256"].as_str(), Some(spec.sha256));
            assert!(
                entry["url"].as_str().unwrap_or("").ends_with(spec.url),
                "manifest url drifted for {}",
                spec.file
            );
        }
    }

    #[test]
    fn bundled_manifest_and_tauri_resources_include_embeddinggemma() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../resources/models/embeddinggemma/manifest.json"
        ))
        .expect("parse bundled embeddinggemma manifest");
        assert_eq!(manifest["model"], MODEL_ID);
        assert_eq!(manifest["revision"], REVISION);
        let files = manifest["files"].as_array().expect("manifest files");
        assert_eq!(files.len(), FILES.len());
        for (entry, spec) in files.iter().zip(FILES.iter()) {
            assert_eq!(entry["file"].as_str(), Some(spec.file));
            assert_eq!(entry["url"].as_str(), Some(spec.url));
            assert_eq!(entry["size"].as_u64(), Some(spec.size));
            assert_eq!(entry["sha256"].as_str(), Some(spec.sha256));
        }
        for conf in [
            include_str!("../../tauri.conf.json"),
            include_str!("../../tauri.windows.conf.json"),
        ] {
            let conf: serde_json::Value = serde_json::from_str(conf).expect("parse tauri config");
            let resources = conf["bundle"]["resources"]
                .as_array()
                .expect("bundle.resources");
            assert!(
                resources
                    .iter()
                    .any(|entry| entry == "resources/models/embeddinggemma"),
                "bundle.resources must bundle read-only EmbeddingGemma weights"
            );
            assert!(
                resources
                    .iter()
                    .any(|entry| entry == "resources/models/chatterbox-nano"),
                "bundle.resources must keep bundled Chatterbox-Nano weights"
            );
        }
    }

    #[test]
    fn bundled_size_check_resolves_ready_without_hashing_or_writing() {
        let dir = tempfile::tempdir().unwrap();
        let bundled = dir.path().join("bundled");
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&bundled).unwrap();
        let wrong = "0000000000000000000000000000000000000000000000000000000000000000";
        let specs = [
            FileSpec {
                file: "graph.onnx",
                url: "graph.onnx",
                size: 3,
                sha256: wrong,
            },
            FileSpec {
                file: "weights.onnx_data",
                url: "weights.onnx_data",
                size: 4,
                sha256: wrong,
            },
            FileSpec {
                file: "tokenizer.json",
                url: "tokenizer.json",
                size: 2,
                sha256: wrong,
            },
        ];
        std::fs::write(bundled.join("graph.onnx"), b"abc").unwrap();
        std::fs::write(bundled.join("weights.onnx_data"), b"defg").unwrap();
        std::fs::write(bundled.join("tokenizer.json"), b"hi").unwrap();
        let mut before: Vec<_> = std::fs::read_dir(&bundled)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        before.sort();
        // Deliberately wrong SHA-256 values still resolve: bundled resources
        // are size-checked only and never hashed at startup.
        let availability =
            availability_from(None, &[bundled.clone()], &cache, false, &specs).unwrap();
        assert_eq!(availability.state, "ready");
        assert_eq!(availability.source, "bundled");
        assert_eq!(
            availability.path.as_deref(),
            Some(bundled.to_string_lossy().as_ref())
        );
        assert!(!bundled.join(".verified").exists());
        let mut after: Vec<_> = std::fs::read_dir(&bundled)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        after.sort();
        assert_eq!(before, after, "bundled directory must stay read-only");
        // A size mismatch rejects the bundled directory and falls back to cache.
        std::fs::write(bundled.join("tokenizer.json"), b"too-long").unwrap();
        let fallback =
            availability_from(None, &[bundled.clone()], &cache, false, &specs).unwrap();
        assert_eq!(fallback.state, "missing");
        assert_eq!(fallback.source, "cache");
        assert!(fallback.path.is_none());
    }

    #[test]
    fn env_bundled_and_cache_resolution_order_reports_source() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("env");
        let bundled = dir.path().join("bundled");
        let cache = dir.path().join("cache");
        for path in [&env, &bundled, &cache] {
            std::fs::create_dir_all(path).unwrap();
        }
        // SHA-256 of "abc".
        let specs = [FileSpec {
            file: "model.onnx",
            url: "model.onnx",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }];
        for path in [&env, &bundled, &cache] {
            std::fs::write(path.join("model.onnx"), b"abc").unwrap();
        }
        let from_env =
            availability_from(Some(&env), std::slice::from_ref(&bundled), &cache, false, &specs)
                .unwrap();
        assert_eq!((from_env.state, from_env.source), ("ready", "env"));
        let from_bundled =
            availability_from(None, std::slice::from_ref(&bundled), &cache, false, &specs).unwrap();
        assert_eq!(
            (from_bundled.state, from_bundled.source),
            ("ready", "bundled")
        );
        assert!(!bundled.join(".verified").exists());
        let from_cache = availability_from(None, &[], &cache, false, &specs).unwrap();
        assert_eq!((from_cache.state, from_cache.source), ("ready", "cache"));
        assert!(!cache.join(".verified").exists());
        let bad_cache = dir.path().join("bad-cache");
        std::fs::create_dir_all(&bad_cache).unwrap();
        std::fs::write(bad_cache.join("model.onnx"), b"abd").unwrap();
        let invalid = availability_from(None, &[], &bad_cache, false, &specs).unwrap();
        assert_eq!((invalid.state, invalid.source), ("invalid", "cache"));
        let downloading =
            availability_from(None, &[], &cache, true, &specs).unwrap();
        assert_eq!(
            (downloading.state, downloading.source),
            ("downloading", "cache")
        );
    }

    #[test]
    fn verify_file_checks_size_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("small.bin"), b"hello").unwrap();
        let spec = FileSpec {
            file: "small.bin",
            url: "",
            size: 5,
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        };
        assert!(verify_file(dir.path(), &spec, true).unwrap());
        assert!(verify_file(dir.path(), &spec, false).unwrap());
        // Wrong digest with the right size must fail.
        let wrong = FileSpec {
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            ..spec
        };
        assert!(!verify_file(dir.path(), &wrong, true).unwrap());
        // Wrong size fails without hashing.
        let short = FileSpec { size: 4, ..wrong };
        assert!(!verify_file(dir.path(), &short, false).unwrap());
    }

    #[test]
    fn document_and_query_inputs_use_task_prefixes() {
        assert_eq!(
            document_input(
                "Transport",
                &["Osmosis".to_string(), "Water".to_string()],
                "Water moves"
            ),
            "title: Transport > Osmosis > Water | text: Water moves"
        );
        assert_eq!(
            document_input("", &[], "Plain body"),
            "title: none | text: Plain body"
        );
        // An H1 identical to the note title is not duplicated in the label.
        assert_eq!(
            document_input(
                "Transport",
                &["Transport".to_string(), "Osmosis".to_string()],
                "Water moves"
            ),
            "title: Transport > Osmosis | text: Water moves"
        );
        assert_eq!(
            document_input("Transport", &["transport".to_string()], "Intro"),
            "title: Transport | text: Intro"
        );
        assert_eq!(
            search_input("osmosis"),
            "task: search result | query: osmosis"
        );
        assert_eq!(
            similarity_input("osmosis"),
            "task: sentence similarity | query: osmosis"
        );
    }

    #[test]
    fn l2_normalization_produces_unit_vectors() {
        let mut vector = vec![3.0f32, 4.0, 0.0];
        l2_normalize(&mut vector);
        assert!((vector[0] - 0.6).abs() < 1e-6);
        assert!((vector[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn embedding_threads_follow_the_setting_within_the_machine() {
        assert_eq!(threads_for(0, 8), 1);
        assert_eq!(threads_for(1, 8), 1);
        assert_eq!(threads_for(4, 8), 4);
        assert_eq!(threads_for(32, 16), 8);
        assert_eq!(threads_for(6, 4), 4);
        assert_eq!(threads_for(2, 0), 1);
        assert!((1..=1024).contains(&physical_cores()));
    }

    /// Memory held by the loaded model and time spent in the session:
    /// `PRISM_GEMMA_MODEL_DIR=… ORT_DYLIB_PATH=… cargo test --lib model_memory -- --ignored --nocapture`
    #[cfg(windows)]
    #[test]
    #[ignore = "measurement: requires PRISM_GEMMA_MODEL_DIR"]
    fn model_memory() {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        fn megabytes() -> (usize, usize) {
            // SAFETY: plain data, sized as stated.
            unsafe {
                let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
                GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                    std::mem::size_of_val(&counters) as u32,
                );
                (counters.PrivateUsage >> 20, counters.WorkingSetSize >> 20)
            }
        }
        let dir = env_dir().expect("PRISM_GEMMA_MODEL_DIR");
        let threads = std::env::var("PRISM_THREADS").map_or(1, |n| n.parse().unwrap());
        let report = |when: &str| {
            let (private, working) = megabytes();
            println!("{when}: private {private} MB, working set {working} MB");
        };
        report("before");
        let model = GemmaEmbedder::load_with(&dir, threads).unwrap();
        report("loaded");
        let sentence = "Osmosis moves water across a membrane towards the saltier side. ";
        let mut vectors = Vec::new();
        let mut spent = std::time::Duration::ZERO;
        // One text per run, as the app embeds, of very different lengths.
        for repeats in [1, 4, 16, 48, 160, 2, 32, 8, 96, 1] {
            let text = document_input("Osmosis", &[], &sentence.repeat(repeats));
            let encoding = model.tokenizer.encode(text, true).unwrap();
            let length = encoding.get_ids().len();
            let ids: Vec<i64> = encoding.get_ids().iter().map(|&v| v as i64).collect();
            let mask: Vec<i64> = encoding.get_attention_mask().iter().map(|&v| v as i64).collect();
            let inputs = ort::inputs![
                "input_ids" => Value::from_array(Array::from_shape_vec((1, length), ids).unwrap()).unwrap(),
                "attention_mask" => Value::from_array(Array::from_shape_vec((1, length), mask).unwrap()).unwrap(),
            ]
            .unwrap();
            let started = std::time::Instant::now();
            let outputs = model.session.run(inputs).unwrap();
            spent += started.elapsed();
            let tensor = outputs["sentence_embedding"].try_extract_tensor::<f32>().unwrap();
            vectors.extend(tensor.iter().copied());
            report(&format!("after {length} tokens"));
        }
        println!("inference {} ms", spent.as_millis());
        if let Ok(out) = std::env::var("PRISM_VECTORS_OUT") {
            let bytes: Vec<u8> = vectors.iter().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(out, bytes).unwrap();
        }
    }

    /// Real-model smoke test. Run with:
    /// `PRISM_GEMMA_MODEL_DIR=/path/to/embeddinggemma cargo test gemma -- --ignored --nocapture`
    ///
    /// Skipped (not failed) when the model directory is not configured so the
    /// normal test suite stays offline and weight-free.
    #[test]
    #[ignore = "requires PRISM_GEMMA_MODEL_DIR pointing at the q8 ONNX files"]
    fn same_topic_scores_higher_than_cross_topic() {
        let Some(dir) = env_dir() else {
            eprintln!("PRISM_GEMMA_MODEL_DIR is not set; skipping EmbeddingGemma smoke test");
            return;
        };
        let embedder = GemmaEmbedder::load_at(&dir).expect("load EmbeddingGemma");
        let texts = vec![
            "Photosynthesis converts light energy into chemical energy inside chloroplasts."
                .to_string(),
            "The Calvin cycle uses ATP and NADPH to fix carbon dioxide in the stroma.".to_string(),
            "The Roman empire expanded across the Mediterranean and built roads.".to_string(),
        ];
        let vectors = embedder
            .embed_similarity_queries(&texts)
            .expect("embed batch");
        assert_eq!(vectors.len(), 3);
        assert_eq!(vectors[0].len(), 768);
        let same = cosine(&vectors[0], &vectors[1]);
        let cross = cosine(&vectors[0], &vectors[2]);
        println!("same-topic={same:.3} cross-topic={cross:.3}");
        assert!(
            same > cross + 0.1,
            "expected same-topic {same} to clearly exceed cross-topic {cross}"
        );
    }
}

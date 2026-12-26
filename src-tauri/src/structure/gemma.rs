//! Shared EmbeddingGemma 300M q8 local embedder.
//!
//! This is the single EmbeddingGemma instance in Prism: both the structure
//! layer (semantic split / generated headings) and the embedding engine
//! (LinkHub, semantic search, RAG) load the model through [`load`], which
//! keeps one verified ONNX session in a process-wide cache.
//!
//! The ONNX graph and its external weight file are downloaded once into the
//! app cache, verified by size and SHA-256, and then executed fully offline.
//! Execution uses the pinned ONNX Runtime 1.18.1 that the rest of the app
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
pub const THREADS: u16 = 2;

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
    session: Session,
    tokenizer: Tokenizer,
    inference: Mutex<()>,
}

static CACHE: OnceLock<Mutex<Option<Arc<GemmaEmbedder>>>> = OnceLock::new();

fn cache() -> &'static Mutex<Option<Arc<GemmaEmbedder>>> {
    CACHE.get_or_init(|| Mutex::new(None))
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
    let embedder = Arc::new(GemmaEmbedder::load(app)?);
    if let Ok(mut guard) = cache().lock() {
        *guard = Some(embedder.clone());
    }
    Ok(embedder)
}

fn env_dir() -> Option<PathBuf> {
    std::env::var_os("PRISM_GEMMA_MODEL_DIR").map(PathBuf::from)
}

/// Resolves the cache directory without creating it or downloading anything.
pub fn cache_model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env_dir() {
        return Ok(dir);
    }
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join(MODEL_DIR))
}

/// Resolves the model directory, downloading into the app cache on first use.
pub fn model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env_dir() {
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
    pub message: String,
}

struct DownloadGuard;
impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOADING.store(false, Ordering::SeqCst);
    }
}

/// Inspects the shared model cache without creating files, downloading, or
/// loading the ONNX session. Used by both model-status commands.
pub fn availability(app: &tauri::AppHandle) -> Result<ModelAvailability, String> {
    let dir = cache_model_dir(app)?;
    if DOWNLOADING.load(Ordering::SeqCst) {
        return Ok(ModelAvailability {
            state: "downloading",
            path: Some(dir.to_string_lossy().to_string()),
            message: "Downloading EmbeddingGemma 300M model…".into(),
        });
    }
    if !dir.is_dir() {
        return Ok(ModelAvailability {
            state: "missing",
            path: None,
            message: "EmbeddingGemma 300M is not downloaded yet. It downloads automatically on first semantic use.".into(),
        });
    }
    let path = Some(dir.to_string_lossy().to_string());
    let marker_ok = marker_matches(&dir);
    let mut existing = 0usize;
    let mut wrong_size = 0usize;
    let mut missing = 0usize;
    for spec in &FILES {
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
            message: "EmbeddingGemma 300M is not downloaded yet. It downloads automatically on first semantic use.".into(),
        });
    }
    if wrong_size > 0 {
        return Ok(ModelAvailability {
            state: "invalid",
            path,
            message: "EmbeddingGemma 300M model files failed size verification; they will be re-downloaded on next semantic use.".into(),
        });
    }
    if missing > 0 {
        return Ok(ModelAvailability {
            state: "missing",
            path,
            message: "EmbeddingGemma 300M download is incomplete; it resumes on first semantic use.".into(),
        });
    }
    if marker_ok {
        return Ok(ModelAvailability {
            state: "ready",
            path,
            message: "Semantic boundary segmentation model is ready.".into(),
        });
    }
    let mut invalid = false;
    for spec in &FILES {
        match cached_hash_ok(&dir, spec) {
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
            message: "EmbeddingGemma 300M model files failed checksum verification; they will be re-downloaded on next semantic use.".into(),
        });
    }
    Ok(ModelAvailability {
        state: "ready",
        path,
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
        #[cfg(target_os = "windows")]
        {
            // Ensure the bundled ONNX Runtime is loaded before ort dereferences
            // it; structure commands may invoke the embedder before the
            // embedding engine has initialized.
            let _ = crate::engine::embeddings::initialize_windows_runtime();
        }
        Self::load_at(&model_dir(app)?)
    }

    pub(crate) fn load_at(dir: &Path) -> Result<Self, String> {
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

        let session = Session::builder()
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX session: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX optimization: {e}"))?
            .with_intra_threads(THREADS as usize)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX intra-op threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX inter-op threads: {e}"))?
            .commit_from_file(&graph)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX commit_from_file: {e}"))?;

        Ok(GemmaEmbedder {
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

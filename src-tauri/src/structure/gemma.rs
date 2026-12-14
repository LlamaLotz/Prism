//! EmbeddingGemma 300M q8 local embedder.
//!
//! This is the primary semantic-split model. The ONNX graph and its external
//! weight file are downloaded once into the app cache, verified by size and
//! SHA-256, and then executed fully offline. Execution uses the pinned ONNX
//! Runtime 1.18.1 that the rest of the app already links.
//!
//! The model is only ever used to produce similarity scores between candidate
//! section windows. It never generates note text.

use ndarray::Array;
use ort::{GraphOptimizationLevel, Session, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::Manager;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

pub const MODEL_NAME: &str = "embeddinggemma-300m-q8";
const MODEL_DIR: &str = "embeddinggemma";
const REVISION: &str = "5090578d9565bb06545b4552f76e6bc2c93e4a66";
const BASE_URL: &str =
    "https://huggingface.co/onnx-community/embeddinggemma-300m-ONNX/resolve/5090578d9565bb06545b4552f76e6bc2c93e4a66/";
const GRAPH: &str = "model_quantized.onnx";
const DATA: &str = "model_quantized.onnx_data";
const TOKENIZER: &str = "tokenizer.json";
const PROMPT_PREFIX: &str = "task: sentence similarity | query: ";
const MAX_TOKENS: usize = 512;
const BATCH: usize = 8;
const VERIFIED_MARKER: &str = ".verified";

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

/// Resolves the model directory, downloading into the app cache on first use.
pub fn model_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env_dir() {
        return Ok(dir);
    }
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join(MODEL_DIR);
    ensure_downloaded(&dir)?;
    Ok(dir)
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

fn ensure_downloaded(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("PERSISTENCE: {e}"))?;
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

impl GemmaEmbedder {
    fn load(app: &tauri::AppHandle) -> Result<Self, String> {
        Self::load_at(&model_dir(app)?)
    }

    fn load_at(dir: &Path) -> Result<Self, String> {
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
            .with_intra_threads(2)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX intra-op threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX inter-op threads: {e}"))?
            .commit_from_file(&graph)
            .map_err(|e| format!("MODEL_UNAVAILABLE: ONNX commit_from_file: {e}"))?;

        Ok(GemmaEmbedder { session, tokenizer })
    }

    fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let prefixed: Vec<String> = texts
            .iter()
            .map(|text| format!("{PROMPT_PREFIX}{text}"))
            .collect();
        let encodings = self
            .tokenizer
            .encode_batch(prefixed, true)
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
            let vector: Vec<f32> = tensor
                .slice(ndarray::s![row as isize, ..])
                .iter()
                .copied()
                .collect();
            if vector.len() != dim {
                return Err("MODEL_INVALID: ragged embedding output".into());
            }
            out.push(vector);
        }
        Ok(out)
    }
}

struct EmbedderShim(Arc<GemmaEmbedder>);

impl super::semantic::Embedder for EmbedderShim {
    fn name(&self) -> &'static str {
        MODEL_NAME
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(BATCH) {
            out.extend(self.0.embed_batch(chunk)?);
        }
        Ok(out)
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
        let vectors = embedder.embed_batch(&texts).expect("embed batch");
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

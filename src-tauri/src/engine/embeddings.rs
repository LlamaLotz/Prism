//! Local semantic embeddings and vector search.
//!
//! Uses the shared EmbeddingGemma 300M q8 ONNX embedder
//! (`crate::structure::gemma`) to produce 768-dimensional embeddings, and
//! `engine::vectors` for nearest-neighbour search at both note and block
//! granularity: binary signatures nominate candidates and the exact vectors in
//! SQLite rank them, so memory does not grow with the vault. The legacy
//! `fastembed` BGE model is retained only as an offline fallback for the
//! structure layer when EmbeddingGemma cannot be loaded.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::engine::model_gate::{self, ModelGate, Priority};

use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use rusqlite::{params, Connection, OptionalExtension};

use crate::db::{
    get_block_texts, load_block_embeddings_for_note, save_note_embedding, BlockEmbedding,
    SemanticMatch,
};
use crate::engine::vectors::{self, BlockHit, NoteHit, Scope, VectorIndex};
use crate::structure::gemma::{self, GemmaEmbedder};

/// Calibrated EmbeddingGemma minimum similarity for a LinkHub match.
/// Runtime-configurable through `linking.similarityThreshold`.
pub const MIN_SIMILARITY_SCORE: f32 = 0.48;

/// Maximum representative query units (intro + section-diverse prose chunks +
/// evenly spread body chunks) used to characterize a note for LinkHub.
const QUERY_UNIT_LIMIT: usize = 24;

/// Number of texts fed to the model per inference pass during backfill.
pub const BACKFILL_BATCH_SIZE: usize = 16;

/// Minimum characters for a block to stand on its own.
const MIN_BLOCK_CHARS: usize = 40;

/// Ultra-short notes rely strictly on exact Keyword/Title Aho-Corasick.
const MIN_SEMANTIC_NOTE_CHARS: usize = 50;

/// Maximum number of blocks kept per note.
pub const MAX_BLOCKS_PER_NOTE: usize = 400;

/// Target clean chunk size (~300–500 tokens at ~4 chars/token).
const TARGET_CHUNK_CHARS: usize = 1_800;
/// Oversized paragraphs are chunked with a small overlap instead of skipped.
const OVERSIZED_BLOCK_CHARS: usize = 1_800;
const OVERSIZED_BLOCK_OVERLAP: usize = 150;

/// Reciprocal-rank-fusion blend weights for dense vs BM25 lexical ranks.
const RRF_DENSE_WEIGHT: f32 = 0.65;
const RRF_BM25_WEIGHT: f32 = 0.35;
const RRF_RANK_CONSTANT: f32 = 60.0;

/// Candidate notes reranked with exact chunk × chunk cosine similarity.
const MAX_RERANK_CANDIDATES: usize = 48;
const MAX_BM25_CANDIDATES: usize = 32;
/// Notes sharing a tag with the query note that join the rerank set.
const MAX_TAG_CANDIDATES: usize = 32;

/// Retained for compatibility with the file-size gates: note-level embeddings
/// truncate to the model context, and blocks handle everything else.
pub const MAX_EMBED_CHARS: usize = 200_000;

/// Whole-note embeddings chunk and average the full note; no front truncation
/// constant is used.

/// Computes cosine similarity between two vectors, normalized to 0.0..=1.0.
#[allow(dead_code)] // public compatibility helper used by tests/callers
pub fn cosine_similarity(vec_a: &[f32], vec_b: &[f32]) -> f32 {
    if vec_a.len() != vec_b.len() || vec_a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for i in 0..vec_a.len() {
        let a = vec_a[i] as f64;
        let b = vec_b[i] as f64;
        dot += a * b;
        norm_a += a * a;
        norm_b += b * b;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    (dot / (norm_a * norm_b).sqrt()) as f32
}

/// Mean-pools embedding vectors element-wise in f64, then L2-normalizes the
/// averaged vector to unit length. Empty input, empty/mismatched vectors, or a
/// zero-norm mean return `None`.
pub fn mean_pool_l2_normalized(vectors: &[Vec<f32>]) -> Option<Vec<f32>> {
    let dimension = vectors.iter().find(|vector| !vector.is_empty())?.len();
    let mut sum = vec![0.0f64; dimension];
    let mut count = 0usize;
    for vector in vectors {
        if vector.len() != dimension {
            continue;
        }
        for (accumulator, value) in sum.iter_mut().zip(vector.iter()) {
            *accumulator += *value as f64;
        }
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let mut mean: Vec<f64> = sum.into_iter().map(|value| value / count as f64).collect();
    let norm = mean.iter().map(|value| value * value).sum::<f64>().sqrt();
    if !norm.is_finite() || norm <= f64::EPSILON {
        return None;
    }
    for value in &mut mean {
        *value /= norm;
    }
    Some(mean.into_iter().map(|value| value as f32).collect())
}

/// Where ranking gets its candidates and their exact vectors.
trait Lookup {
    fn block_hits(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        exclude_note_id: Option<&str>,
    ) -> Result<Vec<BlockHit>, String>;
    fn note_hits(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        exclude_note_id: Option<&str>,
    ) -> Result<Vec<NoteHit>, String>;
    /// All stored `(block_id, vector)` chunks of a note.
    fn chunks_for_note(
        &self,
        conn: &Connection,
        note_id: &str,
    ) -> Result<Vec<(String, Vec<f32>)>, String>;
    /// Whole-note vector, when stored.
    fn vector_for(&self, conn: &Connection, note_id: &str) -> Result<Option<Vec<f32>>, String>;
}

impl Lookup for VectorIndex {
    fn block_hits(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        exclude_note_id: Option<&str>,
    ) -> Result<Vec<BlockHit>, String> {
        self.search_blocks(conn, queries, k, exclude_note_id)
    }

    fn note_hits(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        exclude_note_id: Option<&str>,
    ) -> Result<Vec<NoteHit>, String> {
        self.search_notes(conn, queries, k, exclude_note_id)
    }

    fn chunks_for_note(
        &self,
        conn: &Connection,
        note_id: &str,
    ) -> Result<Vec<(String, Vec<f32>)>, String> {
        Ok(self
            .note_blocks(conn, note_id)?
            .into_iter()
            .map(|block| (block.block_id, block.vector))
            .collect())
    }

    fn vector_for(&self, conn: &Connection, note_id: &str) -> Result<Option<Vec<f32>>, String> {
        self.note_vector(conn, note_id)
    }
}

/// On-disk path of a note (via the notes table)/// On-disk path of a note (via the notes table), if resolvable.
fn note_path(conn: &Connection, note_id: &str) -> Option<String> {
    conn.query_row(
        "SELECT path FROM notes WHERE id = ?1",
        params![note_id],
        |row| row.get(0),
    )
    .ok()
    .or_else(|| {
        conn.query_row(
            "SELECT path FROM knowledge_notes WHERE path = ?1 AND deleted=0",
            params![note_id],
            |row| row.get::<_, String>(0),
        )
        .ok()
    })
    .or_else(|| Path::new(note_id).is_file().then(|| note_id.to_string()))
}

fn note_title(conn: &Connection, note_id: &str) -> String {
    conn.query_row(
        "SELECT title FROM notes WHERE id = ?1",
        params![note_id],
        |row| row.get::<_, String>(0),
    )
    .or_else(|_| {
        conn.query_row(
            "SELECT title FROM knowledge_notes WHERE path = ?1 AND deleted=0",
            params![note_id],
            |row| row.get::<_, String>(0),
        )
    })
    .ok()
    .filter(|title| !title.trim().is_empty())
    .unwrap_or_else(|| {
        Path::new(note_id)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    })
}

fn tags_for_note(conn: &Connection, note_id: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(mut stmt) = conn.prepare("SELECT tag_name FROM tags WHERE note_id=?1") {
        if let Ok(rows) = stmt.query_map(params![note_id], |row| row.get::<_, String>(0)) {
            for row in rows.flatten() {
                if let Some(key) = crate::db::tag_key(&row) {
                    out.insert(key);
                }
            }
        }
    }
    out
}

fn title_tokens(title: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "note", "notes", "untitled",
        "chapter", "section", "page", "part",
    ];
    title
        .split(|c: char| !c.is_alphanumeric())
        .map(|token| token.to_lowercase())
        .filter(|token| token.chars().count() >= 3 && !STOP.contains(&token.as_str()))
        .collect()
}

/// Small title/tag boost applied to aggregated block similarity scores.
fn title_tag_boost(
    query_title: &str,
    query_tags: &HashSet<String>,
    candidate_title: &str,
    candidate_tags: &HashSet<String>,
) -> f32 {
    let shared_tags = query_tags.intersection(candidate_tags).count();
    let tag_boost = (shared_tags as f32 * 0.03).min(0.06);
    let query_tokens = title_tokens(query_title);
    let candidate_tokens = title_tokens(candidate_title);
    let title_boost = if !query_tokens.is_empty()
        && query_tokens
            .iter()
            .any(|token| candidate_tokens.contains(token))
    {
        0.02
    } else {
        0.0
    };
    (tag_boost + title_boost).min(0.08)
}

fn is_short_note(conn: &Connection, note_id: &str) -> bool {
    match note_path(conn, note_id) {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(content) => content.trim().chars().count() < MIN_SEMANTIC_NOTE_CHARS,
            Err(_) => true,
        },
        None => true,
    }
}

fn is_embeddable_content(content: &str) -> bool {
    !content.trim().is_empty()
}

/// True only when the indexed size proves the note too small to mean anything;
/// an unknown size keeps the note.
fn is_empty_note(conn: &Connection, note_id: &str) -> bool {
    conn.prepare_cached("SELECT size_bytes FROM knowledge_notes WHERE path=?1 AND deleted=0")
        .and_then(|mut stmt| {
            stmt.query_row([note_id], |row| row.get::<_, Option<i64>>(0))
                .optional()
        })
        .ok()
        .flatten()
        .flatten()
        .is_some_and(|size| size < MIN_BLOCK_CHARS as i64)
}

/// Both branches seek an index; a disjunction with `lower()` scanned every note.
const TARGET_NOTES_SQL: &str = "SELECT id FROM notes WHERE id = ?1
     UNION SELECT id FROM notes WHERE title = ?1 COLLATE NOCASE";

/// Notes sharing a tag with `note_id`, as extra rerank candidates.
const TAG_NEIGHBOURS_SQL: &str = "SELECT DISTINCT other.note_id FROM tags mine
     JOIN tags other ON other.tag_name = mine.tag_name
     WHERE mine.note_id = ?1 AND other.note_id <> ?1 LIMIT ?2";

fn tag_neighbours(conn: &Connection, note_id: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare_cached(TAG_NEIGHBOURS_SQL)
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![note_id, MAX_TAG_CANDIDATES as i64], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// The part of a generated block id that hashes the embedding input, so a block
/// that only moved keeps its vector. `None` for hand-written anchors.
fn input_key(block_id: &str) -> Option<&str> {
    let (key, index) = block_id.rsplit_once('-')?;
    let hash = key.strip_prefix("block-")?;
    (hash.len() == 8
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && !index.is_empty()
        && index.bytes().all(|b| b.is_ascii_digit()))
    .then_some(key)
}

/// Chunks of a note as it is on disk now.
fn current_chunks(conn: &Connection, note_id: &str) -> Vec<BlockChunk> {
    note_path(conn, note_id)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|content| split_into_sections(&content, &note_title(conn, note_id)))
        .unwrap_or_default()
}

/// Text of each block. Int8 rows keep none, so it is re-derived from the note.
fn block_texts(
    conn: &Connection,
    pairs: &[(String, String)],
) -> Result<HashMap<(String, String), String>, String> {
    let mut texts = get_block_texts(conn, pairs)?;
    let mut missing: HashMap<&str, Vec<&str>> = HashMap::new();
    for pair in pairs {
        if !texts.contains_key(pair) {
            missing.entry(&pair.0).or_default().push(&pair.1);
        }
    }
    for (note_id, block_ids) in missing {
        let chunks = current_chunks(conn, note_id);
        for block_id in block_ids {
            let found = chunks.iter().find(|c| c.id == block_id).or_else(|| {
                let key = input_key(block_id)?;
                chunks.iter().find(|c| input_key(&c.id) == Some(key))
            });
            if let Some(chunk) = found {
                texts.insert(
                    (note_id.to_string(), block_id.to_string()),
                    chunk.text.clone(),
                );
            }
        }
    }
    Ok(texts)
}

/// Up to `limit` representative prose chunks of a note with their vectors.
fn representative_blocks(
    conn: &Connection,
    vectors: &VectorIndex,
    note_id: &str,
    limit: usize,
) -> Result<Vec<(String, String, Vec<f32>)>, String> {
    let blocks = vectors.note_blocks(conn, note_id)?;
    let chunks = if blocks.iter().any(|b| b.text.is_none()) {
        current_chunks(conn, note_id)
    } else {
        Vec::new()
    };
    let by_id: HashMap<&str, &str> = chunks
        .iter()
        .map(|c| (c.id.as_str(), c.text.as_str()))
        .collect();
    let texts: Vec<&str> = blocks
        .iter()
        .map(|block| match &block.text {
            Some(text) => text.as_str(),
            None => by_id.get(block.block_id.as_str()).copied().unwrap_or(""),
        })
        .collect();
    Ok(
        crate::db::select_representative_indices_impl(&texts, &[], &[], limit)
            .into_iter()
            .map(|i| {
                (
                    blocks[i].block_id.clone(),
                    texts[i].to_string(),
                    blocks[i].vector.clone(),
                )
            })
            .collect(),
    )
}

fn query_chunks_for_note(
    conn: &Connection,
    vectors: &VectorIndex,
    note_id: &str,
) -> Result<Vec<QueryChunk>, String> {
    let mut chunks: Vec<QueryChunk> =
        representative_blocks(conn, vectors, note_id, QUERY_UNIT_LIMIT)?
            .into_iter()
            .filter(|(_, _, vector)| !vector.is_empty())
            .map(|(block_id, text, vector)| QueryChunk {
                block_id: Some(block_id),
                text,
                vector,
            })
            .collect();
    if chunks.is_empty() {
        if let Some(vector) = vectors.note_vector(conn, note_id)? {
            if !vector.is_empty() {
                chunks.push(QueryChunk {
                    block_id: None,
                    text: String::new(),
                    vector,
                });
            }
        }
    }
    Ok(chunks)
}

/// Threads reading candidate files; opening each one is a wait of its own.
const FILE_READERS: usize = 4;

/// The cleaned text of each path, in order; `None` where there is no file.
fn cleaned_files(paths: &[String]) -> Vec<Option<String>> {
    let read = |part: &[String]| -> Vec<Option<String>> {
        part.iter()
            .map(|path| {
                Path::new(path).is_file().then(|| {
                    std::fs::read_to_string(path)
                        .map(|raw| clean_markdown_for_embedding(&raw))
                        .unwrap_or_default()
                })
            })
            .collect()
    };
    let size = paths.len().div_ceil(FILE_READERS).max(1);
    std::thread::scope(|scope| {
        let read = &read;
        let readers: Vec<_> = paths
            .chunks(size)
            .map(|part| scope.spawn(move || read(part)))
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| reader.join().expect("file reader"))
            .collect()
    })
}

/// The error `find_related` gives while it cannot answer yet; the Related Notes
/// panel looks for these words.
pub const INDEX_BUILDING: &str = "The semantic index is still being built.";

fn related_notes(
    conn: &Connection,
    vectors: &VectorIndex,
    note_id: &str,
    top_k: usize,
    min_similarity: f32,
) -> Result<Vec<SemanticMatch>, String> {
    if is_empty_note(conn, note_id) || is_short_note(conn, note_id) {
        return Ok(vec![]);
    }
    let mut lap = crate::engine::laps::Lap::start();
    let query_chunks = query_chunks_for_note(conn, vectors, note_id)?;
    lap.mark("query chunks");
    if query_chunks.is_empty() {
        return Err(format!("No embedding stored for note: {note_id}"));
    }
    let query_title = note_title(conn, note_id);
    let raw_content = note_path(conn, note_id)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    let query_cleaned = clean_markdown_for_embedding(&raw_content);
    let query_tags = tags_for_note(conn, note_id);
    let matches = rank_related(
        conn,
        note_id,
        &query_title,
        &query_cleaned,
        &query_chunks,
        vectors,
        vectors,
        top_k,
        min_similarity,
        &query_tags,
    )?;
    // Until the first signature build ends, only keywords and tags nominate
    // notes: an empty answer then means "not yet", not "nothing".
    if matches.is_empty() && !vectors.ready() {
        return Err(INDEX_BUILDING.to_string());
    }
    Ok(matches)
}

/// Block vectors of a note, from the f32 rows or else the int8 rows.
fn stored_block_vectors(
    conn: &Connection,
    note_id: &str,
) -> Result<Vec<(String, Vec<f32>)>, String> {
    let legacy = load_block_embeddings_for_note(conn, note_id)?;
    if !legacy.is_empty() {
        return Ok(legacy.into_iter().map(|(id, _, v)| (id, v)).collect());
    }
    vectors::ensure_columns(conn)?;
    let mut stmt = conn
        .prepare_cached(
            "SELECT block_id, scale, vector FROM block_vectors_i8 WHERE note_id=?1 ORDER BY rowid",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([note_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                vectors::dequantize(row.get::<_, f64>(1)? as f32, &row.get::<_, Vec<u8>>(2)?),
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn excluded_note_ids(
    conn: &Connection,
    note_id: &str,
    kind: &str,
) -> Result<HashSet<String>, String> {
    let mut excluded = HashSet::new();
    let mut stmt = conn
        .prepare("SELECT target FROM denied_links WHERE note_path = ?1 AND kind = ?2")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![note_id, kind], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    for row in rows {
        excluded.insert(row.map_err(|e| e.to_string())?);
    }

    let mut stmt = conn
        .prepare("SELECT target FROM links WHERE source = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![note_id], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut title_resolver = conn
        .prepare(TARGET_NOTES_SQL)
        .map_err(|e| e.to_string())?;
    for row in rows {
        let target = row.map_err(|e| e.to_string())?;
        let resolved = title_resolver
            .query_map(params![target], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for r in resolved {
            excluded.insert(r.map_err(|e| e.to_string())?);
        }
    }
    Ok(excluded)
}

/// Evenly samples items across the whole slice, always retaining the first and
/// last entries so late sections are never dropped or truncated away.
fn select_evenly<T: Clone>(items: &[T], limit: usize) -> Vec<T> {
    if limit == 0 {
        return Vec::new();
    }
    if items.len() <= limit {
        return items.to_vec();
    }
    if limit == 1 {
        return vec![items[0].clone()];
    }
    let last = items.len() - 1;
    (0..limit)
        .map(|step| items[step * last / (limit - 1)].clone())
        .collect()
}

/// Title-anchored, evenly capped embedding inputs for a whole note. Every
/// section is represented (including the tail of very large notes), never
/// replaced by a front slice.
fn note_embedding_inputs(content: &str, title: &str) -> Vec<String> {
    let chunks = split_into_sections(content, title);
    select_evenly(&chunks, MAX_BLOCKS_PER_NOTE)
        .iter()
        .map(|chunk| gemma::document_input(title, &chunk.heading_path, &chunk.text))
        .collect()
}

/// When up-to-date block embeddings already exist in SQLite for this
/// note/content/signature, average them into the whole-note vector without any
/// duplicate ONNX inference.
fn note_vector_from_stored_blocks(
    conn: &Connection,
    note_id: &str,
    content: &str,
    signature: &str,
) -> Result<Option<Vec<f32>>, String> {
    if !input_matches(conn, note_id, block_kind(conn, note_id), content, signature) {
        return Ok(None);
    }
    let vectors: Vec<Vec<f32>> = stored_block_vectors(conn, note_id)?
        .into_iter()
        .map(|(_, vector)| vector)
        .collect();
    Ok(mean_pool_l2_normalized(&vectors))
}

/// Which EmbeddingGemma prompt a free-text relatedness search uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextQueryTask {
    SentenceSimilarity,
}

/// Result of aggregating block hits for one candidate note.
struct NoteAggregate {
    best_block: f32,
    top2_mean: f32,
    best_block_id: Option<String>,
    note_best: f32,
}

impl NoteAggregate {
    fn aggregate_score(&self) -> f32 {
        let block_score = if self.best_block > 0.0 {
            0.7 * self.best_block + 0.3 * self.top2_mean
        } else {
            0.0
        };
        block_score.max(self.note_best)
    }
}

pub type ModelSource = Box<dyn Fn() -> Result<Arc<GemmaEmbedder>, String> + Send + Sync>;

/// The semantic engine: shared EmbeddingGemma model + on-disk vector index.
pub struct EmbeddingEngine {
    last_used: Mutex<std::time::Instant>,
    /// Asked at every inference: the model is not held here, so that reading
    /// stored vectors never loads it and an idle one can be freed.
    embedder: ModelSource,
    model_signature: String,
    vectors: Arc<VectorIndex>,
    database: String,
    min_similarity: Mutex<f32>,
    backfill_batch_size: Mutex<usize>,
}

impl EmbeddingEngine {
    /// [`Self::on_demand`] with an embedder that is already loaded.
    #[cfg(test)]
    pub fn new(
        conn: &Connection,
        embedder: Arc<GemmaEmbedder>,
        config: &crate::config::RuntimeConfig,
    ) -> Result<Self, String> {
        Self::on_demand(conn, Box::new(move || Ok(embedder.clone())), config)
    }

    /// Opens the vault's signature files; `embedder` supplies the model when
    /// text has to be embedded. Vectors from other model signatures are purged
    /// once per model change; notes are never modified, and backfill re-embeds
    /// them in the background.
    pub fn on_demand(
        conn: &Connection,
        embedder: ModelSource,
        config: &crate::config::RuntimeConfig,
    ) -> Result<Self, String> {
        let model_signature = gemma::MODEL_SIGNATURE.to_string();
        let stale = purge_on_model_change(conn, &model_signature)?;
        if stale > 0 {
            println!(
                "[embeddings] purged {stale} embedding row(s) from a previous model; background re-index will refresh them"
            );
        }
        let root = if config.vault_path.is_empty() {
            String::new()
        } else {
            crate::path_util::path_id(Path::new(&config.vault_path))
        };
        let scope = Scope {
            root: root.clone(),
            model: Some(model_signature.clone()),
            dims: gemma::DIMENSIONS,
        };
        let vectors = match vectors::signature_dir(conn, &root) {
            Some(dir) => VectorIndex::open(conn, &dir, scope)?,
            None => VectorIndex::in_memory(conn, scope)?,
        };
        Ok(EmbeddingEngine {
            last_used: Mutex::new(std::time::Instant::now()),
            embedder,
            model_signature,
            vectors,
            database: conn.path().unwrap_or_default().to_string(),
            min_similarity: Mutex::new(config.linking.similarity_threshold.clamp(0.0, 1.0)),
            backfill_batch_size: Mutex::new(config.linking.embedding_batch_size.max(1)),
        })
    }

    pub fn load_model(&self) -> Result<Arc<GemmaEmbedder>, String> {
        (self.embedder)()
    }

    pub fn idle_for(&self) -> std::time::Duration {
        self.last_used.lock().unwrap().elapsed()
    }

    /// One model run per input, so that whoever is waiting for a person gets
    /// the model after the run under way.
    fn embed_inputs_serial(&self, inputs: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        let background = model_gate::background();
        let priority = if background.is_some() {
            Priority::Background
        } else {
            Priority::Note
        };
        let done = std::cell::Cell::new(0);
        ModelGate::shared().run_each(
            priority,
            &inputs,
            || {
                crate::knowledge::jobs::checkpoint()?;
                background
                    .as_ref()
                    .map_or(Ok(()), |between| between(done.get(), inputs.len()))
            },
            |input| {
                *self.last_used.lock().unwrap() = std::time::Instant::now();
                let vector = self
                    .load_model()?
                    .embed_prefixed(std::slice::from_ref(input))?
                    .pop()
                    .ok_or_else(|| "Embedding model returned no output.".to_string())?;
                done.set(done.get() + 1);
                Ok(vector)
            },
        )
    }

    fn embed_single(&self, prefixed: String) -> Result<Vec<f32>, String> {
        self.embed_inputs_serial(vec![prefixed])?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    fn embed_document(&self, title: &str, text: &str) -> Result<Vec<f32>, String> {
        self.embed_single(gemma::document_input(title, &[], text))
    }

    /// The turn of a question somebody waits on. It ends the wait when the job
    /// is cancelled or `given_up` says so.
    fn query_turn(
        &self,
        given_up: Option<&AtomicBool>,
    ) -> Result<model_gate::Turn<'static>, String> {
        let turn = ModelGate::shared().turn(Priority::Query, || {
            if given_up.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return Err("CANCELLED: superseded".to_string());
            }
            crate::knowledge::jobs::checkpoint()
        })?;
        *self.last_used.lock().unwrap() = std::time::Instant::now();
        Ok(turn)
    }

    fn search_query_vector(
        &self,
        text: &str,
        given_up: Option<&AtomicBool>,
    ) -> Result<Vec<f32>, String> {
        let _turn = self.query_turn(given_up)?;
        self.load_model()?
            .embed_search_queries(std::slice::from_ref(&text.to_string()))?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    fn similarity_query_vector(&self, text: &str) -> Result<Vec<f32>, String> {
        let _turn = self.query_turn(None)?;
        self.load_model()?
            .embed_similarity_queries(std::slice::from_ref(&text.to_string()))?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    pub fn search_text(&self, text: &str, limit: usize) -> Result<Vec<SemanticMatch>, String> {
        self.search_text_cancellable(text, limit, None)
    }

    /// As `search_text`, giving up the wait for the model once `given_up` is set.
    pub(crate) fn search_text_cancellable(
        &self,
        text: &str,
        limit: usize,
        given_up: Option<&AtomicBool>,
    ) -> Result<Vec<SemanticMatch>, String> {
        if text.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let vector = self.search_query_vector(text, given_up)?;
        let conn = Connection::open(&self.database).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        let limit = limit.min(1000);
        let min_similarity = self.min_similarity();
        Ok(self
            .vectors
            .search_notes(&conn, &[&vector], limit, None)?
            .into_iter()
            .filter(|hit| hit.score >= min_similarity)
            .take(limit)
            .map(|hit| SemanticMatch {
                note_id: hit.note_id,
                score: hit.score,
                matched_text: None,
                matched_block_id: None,
            })
            .collect())
    }

    /// Semantic query -> indexed blocks.
    pub fn search_blocks(
        &self,
        conn: &Connection,
        text: &str,
        limit: usize,
    ) -> Result<Vec<BlockEmbedding>, String> {
        if text.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let vector = self.search_query_vector(text, None)?;
        let limit = limit.min(1000);
        let mut hits = self.vectors.search_blocks(conn, &[&vector], limit, None)?;
        hits.truncate(limit);
        let pairs: Vec<(String, String)> = hits
            .iter()
            .map(|hit| (hit.note_id.clone(), hit.block_id.clone()))
            .collect();
        let texts = block_texts(conn, &pairs)?;
        Ok(hits
            .into_iter()
            .map(|BlockHit { note_id, block_id, score }| BlockEmbedding {
                text: texts
                    .get(&(note_id.clone(), block_id.clone()))
                    .cloned()
                    .unwrap_or_default(),
                note_id,
                block_id,
                score,
            })
            .collect())
    }

    pub fn min_similarity(&self) -> f32 {
        *self.min_similarity.lock().unwrap()
    }

    pub fn apply_runtime_config(
        &self,
        config: &crate::config::RuntimeConfig,
    ) -> Result<(), String> {
        let threshold = config.linking.similarity_threshold.clamp(0.0, 1.0);
        let batch = config.linking.embedding_batch_size.max(1);
        let mut similarity = self
            .min_similarity
            .lock()
            .map_err(|_| "Embedding settings unavailable; restart Prism")?;
        let mut batch_size = self
            .backfill_batch_size
            .lock()
            .map_err(|_| "Embedding settings unavailable; restart Prism")?;
        *similarity = threshold;
        *batch_size = batch;
        println!(
            "[embeddings] applied runtime config: similarity_threshold={threshold}, backfill_batch={batch}"
        );
        Ok(())
    }

    /// Batched text embedding for legacy/fallback callers.
    pub fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let inputs: Vec<String> = texts
            .iter()
            .map(|text| gemma::similarity_input(text))
            .collect();
        self.embed_inputs_serial(inputs)
    }

    /// Chunk-and-average whole-note embedding: splits the full cleaned note
    /// into title-anchored ~1,800-char chunks, embeds them in batches, and
    /// returns the L2-normalized mean vector. Late sections always contribute.
    fn embed_note_chunk_average(&self, title: &str, content: &str) -> Result<Vec<f32>, String> {
        let inputs = note_embedding_inputs(content, title);
        if inputs.is_empty() {
            let cleaned = clean_markdown_for_embedding(content);
            return self.embed_document(title, &cleaned);
        }
        let vectors = self.embed_inputs_serial(inputs)?;
        mean_pool_l2_normalized(&vectors)
            .ok_or_else(|| "Embedding model returned no note vectors.".to_string())
    }

    pub fn generate_embedding(&self, text: &str) -> Result<Vec<f32>, String> {
        let cleaned = clean_markdown_for_embedding(text);
        if cleaned.chars().count() <= TARGET_CHUNK_CHARS {
            return self.embed_document("", &cleaned);
        }
        let inputs = note_embedding_inputs(text, "");
        if inputs.is_empty() {
            return self.embed_document("", &cleaned);
        }
        let vectors = self.embed_inputs_serial(inputs)?;
        mean_pool_l2_normalized(&vectors)
            .ok_or_else(|| "Embedding model returned no note vectors.".to_string())
    }

    /// Embeds `content` (whole-note document embedding) and persists it.
    /// Markdown/web chrome is cleaned first; the full note is chunked and
    /// mean-pooled so late sections are not front-truncated. The chunks are the
    /// note's blocks, so they are stored as blocks first and never inferred
    /// twice.
    pub fn generate_and_store(
        &self,
        conn: &Connection,
        note_id: &str,
        content: &str,
    ) -> Result<(), String> {
        unless_renamed(conn, note_id, self.store_note(conn, note_id, content))
    }

    fn store_note(&self, conn: &Connection, note_id: &str, content: &str) -> Result<(), String> {
        let cleaned = clean_markdown_for_embedding(content);
        if !is_embeddable_content(&cleaned) {
            crate::db::clear_note_embedding(conn, note_id)?;
            println!("[embeddings] purged embedding for empty note: {note_id}");
            // Recorded so the backfill does not revisit it until it changes.
            return provenance(conn, note_id, "note", content, &self.model_signature);
        }
        if input_matches(conn, note_id, "note", content, &self.model_signature)
            && crate::db::get_note_embedding(conn, note_id)?.is_some()
        {
            return Ok(());
        }

        self.generate_and_store_blocks(conn, note_id, content)?;
        let vector = match note_vector_from_stored_blocks(
            conn,
            note_id,
            content,
            &self.model_signature,
        )? {
            Some(vector) => vector,
            None => self.embed_note_chunk_average(&note_title(conn, note_id), content)?,
        };
        crate::knowledge::jobs::checkpoint()?;
        ensure_current(note_id, content)?;
        save_note_embedding(conn, note_id, &vector)?;
        provenance(conn, note_id, "note", content, &self.model_signature)
    }

    fn note_query_units(&self, conn: &Connection, note_id: &str) -> Result<Vec<Vec<f32>>, String> {
        let whole = self
            .vectors
            .note_vector(conn, note_id)?
            .filter(|vector| vector.len() == gemma::DIMENSIONS);
        let block_limit = if whole.is_some() {
            QUERY_UNIT_LIMIT.saturating_sub(1)
        } else {
            QUERY_UNIT_LIMIT
        };
        let mut units: Vec<Vec<f32>> =
            representative_blocks(conn, &self.vectors, note_id, block_limit)?
                .into_iter()
                .map(|(_, _, vector)| vector)
                .collect();
        if let Some(whole) = whole {
            units.insert(0, whole);
        }
        units.truncate(QUERY_UNIT_LIMIT);
        Ok(units)
    }

    fn aggregate_matches(
        &self,
        conn: &Connection,
        units: &[Vec<f32>],
        top_k: usize,
        exclude_note_id: Option<&str>,
        query_title: &str,
        query_tags: &HashSet<String>,
    ) -> Result<Vec<SemanticMatch>, String> {
        let candidate_k = top_k.max(8).saturating_mul(4);
        let mut block_scores: HashMap<(String, String), f32> = HashMap::new();
        let mut note_scores: HashMap<String, f32> = HashMap::new();
        let queries: Vec<&[f32]> = units.iter().map(Vec::as_slice).collect();
        for hit in self
            .vectors
            .search_blocks(conn, &queries, candidate_k, exclude_note_id)?
        {
            block_scores.insert((hit.note_id, hit.block_id), hit.score);
        }
        for hit in self
            .vectors
            .search_notes(conn, &queries, candidate_k, exclude_note_id)?
        {
            note_scores.insert(hit.note_id, hit.score);
        }
        let mut by_note: HashMap<String, Vec<(f32, String)>> = HashMap::new();
        for ((note_id, block_id), score) in block_scores {
            by_note.entry(note_id).or_default().push((score, block_id));
        }
        let mut aggregated: HashMap<String, NoteAggregate> = HashMap::new();
        for (note_id, mut scores) in by_note {
            scores.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            let best = scores.first().map(|(score, _)| *score).unwrap_or(0.0);
            let best_block_id = scores.first().map(|(_, block_id)| block_id.clone());
            let top2 = if scores.len() >= 2 {
                (scores[0].0 + scores[1].0) / 2.0
            } else {
                best
            };
            let note_best = note_scores.get(&note_id).copied().unwrap_or(0.0);
            aggregated.insert(
                note_id,
                NoteAggregate {
                    best_block: best,
                    top2_mean: top2,
                    best_block_id,
                    note_best,
                },
            );
        }
        for (note_id, score) in note_scores {
            aggregated.entry(note_id).or_insert(NoteAggregate {
                best_block: 0.0,
                top2_mean: 0.0,
                best_block_id: None,
                note_best: score,
            });
        }

        let min_sim = self.min_similarity();
        let mut prelim: Vec<(String, f32, Option<String>)> = aggregated
            .into_iter()
            .map(|(note_id, aggregate)| {
                (
                    note_id,
                    aggregate.aggregate_score(),
                    aggregate.best_block_id,
                )
            })
            .collect();
        prelim.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        prelim.truncate(candidate_k);

        let excluded = match exclude_note_id {
            Some(note_id) => excluded_note_ids(conn, note_id, "semantic")?,
            None => HashSet::new(),
        };
        let mut matches = Vec::new();
        for (candidate_id, raw_score, block_id) in prelim {
            if exclude_note_id.is_some_and(|excluded_id| excluded_id == candidate_id)
                || excluded.contains(&candidate_id)
                || is_empty_note(conn, &candidate_id)
            {
                continue;
            }
            let candidate_title = note_title(conn, &candidate_id);
            let candidate_tags = tags_for_note(conn, &candidate_id);
            let boost = title_tag_boost(
                query_title,
                query_tags,
                &candidate_title,
                &candidate_tags,
            );
            let score = (raw_score + boost).clamp(0.0, 1.0);
            if score < min_sim {
                continue;
            }
            matches.push(SemanticMatch {
                note_id: candidate_id,
                score,
                matched_text: None,
                matched_block_id: block_id,
            });
        }
        matches.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.note_id.cmp(&b.note_id)));
        // Only the notes about to be returned are checked on disk.
        let matches_on_disk = matches
            .into_iter()
            .filter(|m| Path::new(&m.note_id).is_file());
        let mut matches: Vec<SemanticMatch> = matches_on_disk.take(top_k).collect();

        let keys: Vec<(String, String)> = matches
            .iter()
            .filter_map(|m| {
                m.matched_block_id
                    .as_ref()
                    .map(|block_id| (m.note_id.clone(), block_id.clone()))
            })
            .collect();
        if !keys.is_empty() {
            let texts = block_texts(conn, &keys)?;
            for m in matches.iter_mut() {
                if let Some(block_id) = &m.matched_block_id {
                    m.matched_text = texts.get(&(m.note_id.clone(), block_id.clone())).cloned();
                }
            }
        }
        Ok(matches)
    }

    /// Finds the top-K conceptually related notes for `note_id` using exact
    /// chunk-to-chunk MaxSim / top-3 dense matching over selected clean chunks
    /// blended (Reciprocal Rank Fusion) with FTS5 BM25 lexical candidates, plus
    /// title/tag boosts. Large notes are chunked, never rejected.
    pub fn find_related(
        &self,
        conn: &Connection,
        note_id: &str,
        top_k: usize,
    ) -> Result<Vec<SemanticMatch>, String> {
        crate::engine::backfill::note_opened(note_id);
        related_notes(conn, &self.vectors, note_id, top_k, self.min_similarity())
    }

    /// Finds notes semantically related to free-text (query/topic/LINK_SUGGEST)
    /// using representative block+note aggregation. Uses the requested
    /// EmbeddingGemma task prefix: sentence similarity for note/topic
    /// relatedness, search result for search-style queries.
    pub(crate) fn find_related_text(
        &self,
        conn: &Connection,
        text: &str,
        limit: usize,
        task: TextQueryTask,
    ) -> Result<Vec<SemanticMatch>, String> {
        if text.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let vector = match task {
            TextQueryTask::SentenceSimilarity => self.similarity_query_vector(text)?,
        };
        self.aggregate_matches(
            conn,
            &[vector],
            limit,
            None,
            text,
            &HashSet::new(),
        )
    }

    /// Embeds a note's blocks with heading-aware chunking and replaces its
    /// stored block vectors.
    pub fn generate_and_store_blocks(
        &self,
        conn: &Connection,
        note_id: &str,
        content: &str,
    ) -> Result<(), String> {
        unless_renamed(conn, note_id, self.store_blocks(conn, note_id, content))
    }

    fn store_blocks(&self, conn: &Connection, note_id: &str, content: &str) -> Result<(), String> {
        let title = note_title(conn, note_id);
        let chunks = split_into_sections(content, &title);
        let kind = block_kind(conn, note_id);
        if input_matches(conn, note_id, kind, content, &self.model_signature)
            && (chunks.is_empty() || !stored_block_vectors(conn, note_id)?.is_empty())
        {
            return Ok(());
        }

        // Reuse vectors of blocks whose embedding input is unchanged.
        let mut by_key: HashMap<String, Vec<f32>> = HashMap::new();
        let mut by_anchor: HashMap<String, Vec<f32>> = HashMap::new();
        if known_model(conn, note_id, kind, &self.model_signature) {
            for (block_id, vector) in stored_block_vectors(conn, note_id)? {
                match input_key(&block_id) {
                    Some(key) => by_key.insert(key.to_string(), vector),
                    None => by_anchor.insert(block_id, vector),
                };
            }
        }

        let mut rows: Vec<(String, Vec<f32>)> = Vec::with_capacity(chunks.len());
        let mut to_embed: Vec<&BlockChunk> = Vec::new();
        for chunk in &chunks {
            let reused = match input_key(&chunk.id) {
                Some(key) => by_key.get(key),
                None => by_anchor
                    .get(&chunk.id)
                    .filter(|_| anchor_unchanged(conn, note_id, chunk)),
            };
            match reused {
                Some(vector) => rows.push((chunk.id.clone(), vector.clone())),
                None => to_embed.push(chunk),
            }
        }
        let inputs: Vec<String> = to_embed
            .iter()
            .map(|chunk| gemma::document_input(&title, &chunk.heading_path, &chunk.text))
            .collect();
        let new_vectors = if inputs.is_empty() {
            Vec::new()
        } else {
            self.embed_inputs_serial(inputs)?
        };
        if new_vectors.len() != to_embed.len() {
            return Err(format!(
                "Embedding model returned {} vectors for {} blocks",
                new_vectors.len(),
                to_embed.len()
            ));
        }
        rows.extend(to_embed.iter().map(|c| c.id.clone()).zip(new_vectors));

        crate::knowledge::jobs::checkpoint()?;
        ensure_current(note_id, content)?;
        vectors::write_blocks(
            conn,
            note_id,
            &rows,
            &crate::knowledge::blocks::hash(content),
            &self.model_signature,
        )?;
        let chunk_pairs: Vec<(String, String)> = chunks
            .into_iter()
            .map(|chunk| (chunk.id, chunk.text))
            .collect();
        map_chunks(conn, note_id, &chunk_pairs, &self.model_signature)
    }

    /// Why the search index is behind or missing, while that is so.
    pub(crate) fn index_failure(&self) -> Option<String> {
        self.vectors.failure()
    }

    /// Returns the top-K semantically matching blocks from other notes for
    /// `note_id`, using representative query units.
    pub fn find_block_matches(
        &self,
        conn: &Connection,
        note_id: &str,
        top_k: usize,
    ) -> Result<Vec<BlockEmbedding>, String> {
        crate::engine::backfill::note_opened(note_id);
        if is_empty_note(conn, note_id) || is_short_note(conn, note_id) {
            return Ok(vec![]);
        }
        let units = self.note_query_units(conn, note_id)?;
        if units.is_empty() {
            return Err(format!("No embedding stored for note: {note_id}"));
        }
        let excluded = excluded_note_ids(conn, note_id, "block")?;
        let min_sim = self.min_similarity();
        let candidate_k = top_k.max(8).saturating_mul(4);
        let queries: Vec<&[f32]> = units.iter().map(Vec::as_slice).collect();
        let best: HashMap<(String, String), f32> = self
            .vectors
            .search_blocks(conn, &queries, candidate_k, Some(note_id))?
            .into_iter()
            .filter(|hit| hit.score >= min_sim && !excluded.contains(&hit.note_id))
            .map(|hit| ((hit.note_id, hit.block_id), hit.score))
            .collect();
        let mut scored: Vec<((String, String), f32)> = best.into_iter().collect();
        scored.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then(a.0 .0.cmp(&b.0 .0))
                .then(a.0 .1.cmp(&b.0 .1))
        });
        // Only the blocks about to be returned are checked on disk.
        let scored: Vec<((String, String), f32)> = scored
            .into_iter()
            .filter(|((note_id, _), _)| {
                !is_empty_note(conn, note_id) && Path::new(note_id).is_file()
            })
            .take(top_k)
            .collect();

        let pairs: Vec<(String, String)> = scored
            .iter()
            .map(|((note_id, block_id), _)| (note_id.clone(), block_id.clone()))
            .collect();
        let texts = block_texts(conn, &pairs)?;
        Ok(scored
            .into_iter()
            .map(|((note_id, block_id), score)| BlockEmbedding {
                text: texts
                    .get(&(note_id.clone(), block_id.clone()))
                    .cloned()
                    .unwrap_or_default(),
                note_id,
                block_id,
                score,
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Markdown cleaning for embeddings
// ---------------------------------------------------------------------------

fn html_comment_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?s)<!--.*?-->").expect("valid html comment regex"))
}

fn html_tag_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"</?[A-Za-z][^>]*>").expect("valid html tag regex"))
}

fn citation_bracket_link_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[\[[^\]]*\]\]\(\s*#[^)]*\)").expect("valid citation link regex"))
}

fn citation_anchor_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\[[^\]]*\]\(\s*#cite[^)]*\)").expect("valid citation anchor regex"))
}

/// Finds the matching bracket/paren for balanced Markdown link parsing.
fn find_matching_delimiter(chars: &[char], start: usize, open: char, close: char) -> Option<usize> {
    if chars.get(start) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    for (offset, &ch) in chars.iter().enumerate().skip(start) {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(offset);
            }
        }
    }
    None
}

/// Drops Markdown images `![alt](url)` and converts inline links
/// `[anchor text](target)` to `anchor text`. Balanced parentheses inside URLs
/// (for example `.../Bach_(composer)`) are handled; `[[wiki links]]` are left
/// untouched unless rendered as an html2md citation (`[[1]](#cite_note-1)`).
fn strip_markdown_links_and_images(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '!' && chars.get(index + 1) == Some(&'[') {
            if let Some(close_bracket) =
                find_matching_delimiter(&chars, index + 1, '[', ']')
            {
                if chars.get(close_bracket + 1) == Some(&'(') {
                    if let Some(close_paren) =
                        find_matching_delimiter(&chars, close_bracket + 1, '(', ')')
                    {
                        index = close_paren + 1;
                        continue;
                    }
                }
            }
        }
        if chars[index] == '[' {
            if let Some(close_bracket) = find_matching_delimiter(&chars, index, '[', ']') {
                if chars.get(close_bracket + 1) == Some(&'(') {
                    if let Some(close_paren) =
                        find_matching_delimiter(&chars, close_bracket + 1, '(', ')')
                    {
                        let wiki_style = chars.get(index + 1) == Some(&'[');
                        let label_start = if wiki_style { index + 2 } else { index + 1 };
                        let label_end = if wiki_style {
                            close_bracket.saturating_sub(1)
                        } else {
                            close_bracket
                        };
                        if label_end > label_start {
                            out.extend(&chars[label_start..label_end]);
                        }
                        index = close_paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn bare_url_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)\bhttps?://[^\s<>()]+").expect("valid URL regex"))
}

fn footnote_marker_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\[\s*(?:\d+|[a-z](?:\s*,\s*[a-z])?|citation needed|edit|note\s+\d+|nb\s+\d+|clarification needed|when\?|according to whom\?|improper synthesis\?)\s*\]",
        )
        .expect("valid footnote marker regex")
    })
}

fn navbox_marker_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\bv\s*[·•∙|]\s*[td]\s*[·•∙|]\s*e\b").expect("valid navbox regex")
    })
}

fn is_code_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 3
        && trimmed
            .chars()
            .all(|c| matches!(c, '-' | '*' | '_') || c.is_whitespace())
        && trimmed.chars().filter(|c| !c.is_whitespace()).count() >= 3
}

fn collapse_inline_whitespace(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn chrome_line_key(line: &str) -> String {
    let stripped = line
        .trim()
        .trim_start_matches(['>', '-', '*', '#', ' ', '\t'])
        .trim()
        .trim_matches('*')
        .trim();
    collapse_inline_whitespace(stripped).to_lowercase()
}

fn is_chrome_line(line: &str) -> bool {
    let lower = chrome_line_key(line);
    if lower.is_empty() {
        return false;
    }
    const CHROME_LINES: &[&str] = &[
        "jump to content",
        "main menu",
        "toggle the table of contents",
        "from wikipedia, the free encyclopedia",
        "search",
        "donate",
        "create account",
        "log in",
        "personal tools",
        "appearance",
        "move to sidebar",
        "hide",
        "navigation menu",
        "contents",
        "tools",
        "print/export",
        "languages",
        "sidebar",
        "view history",
        "talk",
        "read",
        "edit source",
        "menu",
    ];
    if CHROME_LINES.contains(&lower.as_str()) {
        return true;
    }
    if lower.starts_with("source url:") || lower.starts_with("url:") {
        return true;
    }
    // Wikipedia's condensed language selector, e.g. "47 languages".
    if let Some(prefix) = lower.strip_suffix(" languages") {
        let prefix = prefix.trim();
        if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    false
}

fn heading_level_and_title(line: &str) -> Option<(u8, String)> {
    markdown_heading(line)
}

const BOILERPLATE_HEADINGS: &[&str] = &[
    "references",
    "external links",
    "see also",
    "further reading",
    "citations",
    "categories",
    "navigation menu",
    "bibliography",
];

fn heading_is_boilerplate(title: &str) -> Option<bool> {
    let lower = title
        .trim()
        .trim_end_matches("[edit]")
        .trim()
        .to_lowercase();
    if BOILERPLATE_HEADINGS.contains(&lower.as_str()) {
        return Some(true);
    }
    if lower == "notes" || lower == "sources" {
        // Conditional: drop only when the section body is chrome/citations.
        return Some(false);
    }
    None
}

fn section_body_is_chrome(body: &[String]) -> bool {
    let non_empty: Vec<&str> = body
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }
    let mut chrome_lines = 0usize;
    let mut prose_lines = 0usize;
    for line in &non_empty {
        let lower = line.to_lowercase();
        let list_like = line.starts_with('*')
            || line.starts_with('-')
            || line.starts_with('+')
            || line.starts_with('^')
            || line
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit());
        let citation_like = lower.contains("isbn")
            || lower.contains("doi")
            || lower.contains("archived")
            || lower.contains("retrieved")
            || lower.contains("cite ")
            || lower.contains("http://")
            || lower.contains("https://");
        let words = line.split_whitespace().count();
        if list_like || citation_like {
            chrome_lines += 1;
        } else if words >= 12 {
            prose_lines += 1;
        } else {
            chrome_lines += 1;
        }
    }
    chrome_lines >= prose_lines && prose_lines <= 1
}

fn clean_line_for_embedding(line: &str) -> String {
    let mut text = line.trim_end().replace('\t', " ");
    if text.contains("<!--") {
        text = html_comment_regex().replace_all(&text, "").into_owned();
    }
    if text.contains('<') && text.contains('>') {
        text = html_tag_regex().replace_all(&text, "").into_owned();
    }
    if text.contains("#cite") || text.contains("](#") {
        text = citation_bracket_link_regex().replace_all(&text, "").into_owned();
        text = citation_anchor_regex().replace_all(&text, "").into_owned();
    }
    if text.contains("![") || text.contains("](") {
        text = strip_markdown_links_and_images(&text);
    }
    if text.contains('[') {
        text = footnote_marker_regex().replace_all(&text, "").into_owned();
        text = text.replace("[]", "");
    }
    if text.contains("http://") || text.contains("https://") || text.contains("HTTP://") || text.contains("HTTPS://") {
        text = bare_url_regex().replace_all(&text, "").into_owned();
    }
    collapse_inline_whitespace(&text)
}

/// Cleans Markdown / web-clipped content before embedding or chunking:
/// strips YAML frontmatter, linker footers, HTML comments/tags, `Source URL`
/// headers, Wikipedia/clipper UI chrome, footnote/citation markers, images,
/// raw URLs and trailing boilerplate sections (References, External links, …)
/// while preserving real headings, prose, and link anchor text.
pub fn clean_markdown_for_embedding(content: &str) -> String {
    let body = strip_metadata(content);
    // Strip HTML comments across lines before splitting.
    let body = if body.contains("<!--") {
        html_comment_regex().replace_all(body, "").into_owned()
    } else {
        body.to_string()
    };
    let raw_lines: Vec<&str> = body.lines().collect();

    // Pass 1: clean each non-code line; code fences stay byte-intact.
    let mut processed: Vec<String> = Vec::with_capacity(raw_lines.len());
    let mut in_code = false;
    let mut code_fence = String::new();
    for line in &raw_lines {
        let trimmed_start = line.trim_start();
        if is_code_fence(line) {
            if !in_code {
                let ch = trimmed_start.chars().next().unwrap_or('`');
                code_fence = std::iter::repeat(ch)
                    .take(trimmed_start.chars().take_while(|c| *c == ch).count())
                    .collect();
                in_code = true;
            } else if trimmed_start.starts_with(&code_fence)
                && trimmed_start
                    .trim_end()
                    .chars()
                    .all(|c| code_fence.starts_with(c))
            {
                in_code = false;
            }
            processed.push(line.trim_end().to_string());
            continue;
        }
        if in_code {
            processed.push(line.trim_end().to_string());
        } else {
            processed.push(clean_line_for_embedding(line));
        }
    }

    // Pass 2: compute boilerplate-section and navbox-table drop ranges.
    let mut dropped = vec![false; processed.len()];
    let mut i = 0usize;
    let mut in_code = false;
    while i < processed.len() {
        let line = processed[i].as_str();
        if is_code_fence(line) {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if in_code {
            i += 1;
            continue;
        }
        // Navbox table blocks (`v · t · e`) are pure navigation chrome.
        if line.trim_start().starts_with('|') {
            let start = i;
            let mut end = i;
            let mut has_navbox = false;
            while end < processed.len() && processed[end].trim_start().starts_with('|') {
                if navbox_marker_regex().is_match(&processed[end]) {
                    has_navbox = true;
                }
                end += 1;
            }
            if has_navbox {
                for slot in &mut dropped[start..end] {
                    *slot = true;
                }
                i = end;
                continue;
            }
        }
        if let Some((level, title)) = heading_level_and_title(line) {
            if let Some(always_drop) = heading_is_boilerplate(&title) {
                let start = i;
                let mut end = i + 1;
                let mut scan_in_code = false;
                while end < processed.len() {
                    let candidate = processed[end].as_str();
                    if is_code_fence(candidate) {
                        scan_in_code = !scan_in_code;
                        end += 1;
                        continue;
                    }
                    if !scan_in_code {
                        if let Some((next_level, _)) = heading_level_and_title(candidate) {
                            if next_level <= level {
                                break;
                            }
                        }
                    }
                    end += 1;
                }
                let body_lines: Vec<String> = processed[start + 1..end].to_vec();
                let drop_section = always_drop || section_body_is_chrome(&body_lines);
                if drop_section {
                    for slot in &mut dropped[start..end] {
                        *slot = true;
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }

    // Pass 3: filter, drop chrome/blank-line runs, preserve code exactly.
    let mut out: Vec<String> = Vec::with_capacity(processed.len());
    let mut in_code = false;
    let mut blank_run = 0usize;
    for (index, line) in processed.iter().enumerate() {
        if dropped[index] {
            continue;
        }
        if is_code_fence(line) {
            in_code = !in_code;
            out.push(line.clone());
            blank_run = 0;
            continue;
        }
        if in_code {
            out.push(line.clone());
            continue;
        }
        if line.trim().is_empty() || is_horizontal_rule(line) {
            blank_run += 1;
            if blank_run == 1 && !out.is_empty() {
                out.push(String::new());
            }
            continue;
        }
        if is_chrome_line(line) || navbox_marker_regex().is_match(line) {
            continue;
        }
        blank_run = 0;
        out.push(line.clone());
    }
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    while out.first().is_some_and(|line| line.trim().is_empty()) {
        out.remove(0);
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------
// Text splitting
// ---------------------------------------------------------------------------

/// FNV-1a 32-bit hash used to derive stable, deterministic block ids.
fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c9dc5;
    for &b in bytes {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    hash
}

fn existing_anchor(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        if let Some(pos) = t.rfind('^') {
            let id = t[pos + 1..].trim();
            if !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Strips the machine-generated linker footer and YAML frontmatter so only the
/// note's real body is chunked.
fn strip_metadata(content: &str) -> &str {
    let mut s = content;
    if let Some(start) = s.find("<!-- LINKER_START -->") {
        s = &s[..start];
    }
    if s.trim_start().starts_with("---") {
        let body = s.trim_start();
        if let Some(end_rel) = body[3..].find("\n---") {
            s = &body[3 + end_rel + 4..];
        }
    }
    s
}

/// A heading-aware chunk with the raw text stored in SQLite.
#[derive(Clone, Debug)]
pub struct BlockChunk {
    pub id: String,
    pub text: String,
    pub heading_path: Vec<String>,
}

#[derive(Clone, Debug)]
struct RawBlock {
    text: String,
    heading_path: Vec<String>,
    atomic: bool,
}

fn markdown_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    if title.is_empty() {
        None
    } else {
        Some((hashes as u8, title.to_string()))
    }
}

fn table_delimiter_row(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains('|')
        && trimmed.contains('-')
        && trimmed
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn table_start(lines: &[&str], index: usize) -> bool {
    let trimmed = lines[index].trim_start();
    if trimmed.starts_with('|') {
        return true;
    }
    index + 1 < lines.len() && lines[index].contains('|') && table_delimiter_row(lines[index + 1])
}

fn heading_path_of(stack: &[(u8, String)]) -> Vec<String> {
    stack.iter().map(|(_, title)| title.clone()).collect()
}

fn flush_prose(
    buffer: &mut String,
    pending_headings: &mut Vec<String>,
    out: &mut Vec<RawBlock>,
    heading_path: &[String],
) {
    let text = buffer.trim();
    if !text.is_empty() {
        let mut combined = String::new();
        for heading in pending_headings.drain(..) {
            combined.push_str(&heading);
            combined.push('\n');
        }
        combined.push_str(text);
        out.push(RawBlock {
            text: combined,
            heading_path: heading_path.to_vec(),
            atomic: false,
        });
    }
    buffer.clear();
}

fn push_atomic_with_headings(
    text: &str,
    pending_headings: &mut Vec<String>,
    out: &mut Vec<RawBlock>,
    heading_path: &[String],
) {
    let body = text.trim();
    if body.is_empty() {
        return;
    }
    let mut combined = String::new();
    for heading in pending_headings.drain(..) {
        combined.push_str(&heading);
        combined.push('\n');
    }
    combined.push_str(body);
    out.push(RawBlock {
        text: combined,
        heading_path: heading_path.to_vec(),
        atomic: true,
    });
}

/// Splits a note body into raw blocks. A heading is never emitted on its own:
/// it stays pending until the next prose/table/code block starts and is then
/// merged into that block's leading text. Consecutive headings accumulate onto
/// the following block; trailing headings at EOF are attached to the previous
/// block.
fn collect_raw_blocks(body: &str) -> Vec<RawBlock> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out: Vec<RawBlock> = Vec::new();
    let mut stack: Vec<(u8, String)> = Vec::new();
    let mut pending_headings: Vec<String> = Vec::new();
    let mut buffer = String::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_prose(
                &mut buffer,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            i += 1;
            continue;
        }
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            flush_prose(
                &mut buffer,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            let ch = t.chars().next().expect("fence char");
            let width = t.chars().take_while(|c| *c == ch).count();
            let start = i;
            i += 1;
            while i < lines.len() {
                let s = lines[i].trim();
                let closing = s.chars().take_while(|c| *c == ch).count() >= width
                    && s.chars().all(|c| c == ch);
                i += 1;
                if closing {
                    break;
                }
            }
            let text = lines[start..i].join("\n").trim().to_string();
            push_atomic_with_headings(
                &text,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            continue;
        }
        if let Some((level, title)) = markdown_heading(line) {
            flush_prose(
                &mut buffer,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            stack.retain(|(existing_level, _)| *existing_level < level);
            stack.push((level, title));
            pending_headings.push(line.trim_end().to_string());
            i += 1;
            continue;
        }
        if table_start(&lines, i) {
            flush_prose(
                &mut buffer,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            let start = i;
            i += 1;
            while i < lines.len() {
                let s = lines[i].trim_start();
                if s.trim().is_empty()
                    || !lines[i].contains('|')
                    || markdown_heading(lines[i]).is_some()
                    || s.starts_with("```")
                    || s.starts_with("~~~")
                {
                    break;
                }
                i += 1;
            }
            let text = lines[start..i].join("\n").trim().to_string();
            push_atomic_with_headings(
                &text,
                &mut pending_headings,
                &mut out,
                &heading_path_of(&stack),
            );
            continue;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(line.trim_end());
        i += 1;
    }
    flush_prose(
        &mut buffer,
        &mut pending_headings,
        &mut out,
        &heading_path_of(&stack),
    );
    if !pending_headings.is_empty() {
        let trailing = pending_headings.join("\n");
        if let Some(last) = out.last_mut() {
            last.text.push('\n');
            last.text.push_str(&trailing);
        }
    }
    out
}

/// Defensive normalization: any block whose lines are all headings is merged
/// into its following block (or appended to the previous one at EOF). This
/// guarantees `split_into_sections` never yields a standalone heading chunk.
fn merge_heading_only_blocks(blocks: Vec<RawBlock>) -> Vec<RawBlock> {
    let mut out: Vec<RawBlock> = Vec::with_capacity(blocks.len());
    let mut pending: Vec<String> = Vec::new();
    for block in blocks {
        let heading_only = block
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .all(|line| markdown_heading(line).is_some());
        if heading_only {
            pending.push(block.text);
            continue;
        }
        if !pending.is_empty() {
            let mut combined = pending.drain(..).collect::<Vec<_>>().join("\n");
            combined.push('\n');
            combined.push_str(&block.text);
            out.push(RawBlock {
                text: combined,
                heading_path: block.heading_path,
                atomic: block.atomic,
            });
        } else {
            out.push(block);
        }
    }
    if !pending.is_empty() {
        let trailing = pending.join("\n");
        if let Some(last) = out.last_mut() {
            last.text.push('\n');
            last.text.push_str(&trailing);
        }
    }
    out
}

fn find_break(chars: &[char], start: usize, hard_end: usize) -> usize {
    if hard_end >= chars.len() {
        return hard_end;
    }
    let span = hard_end.saturating_sub(start);
    let min_end = start + (span * 2 / 3).max(1);
    for i in (min_end..hard_end).rev() {
        let c = chars[i];
        if c == '\n' {
            return (i + 1).min(hard_end);
        }
        if matches!(c, '.' | '!' | '?' | ';' | '。' | '！' | '？') {
            if i + 1 >= hard_end || chars[i + 1].is_whitespace() {
                return i + 1;
            }
        }
    }
    for i in (min_end..hard_end).rev() {
        if chars[i].is_whitespace() {
            return (i + 1).min(hard_end);
        }
    }
    hard_end
}

/// Splits an oversized paragraph at sentence/word boundaries with a slight
/// character overlap so no chunk exceeds `max_chars`.
fn split_oversized_text(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return vec![text.trim().to_string()];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let hard_end = (start + max_chars).min(chars.len());
        let end = if hard_end == chars.len() {
            hard_end
        } else {
            find_break(&chars, start, hard_end).max(start + 1)
        };
        let piece: String = chars[start..end].iter().collect();
        let trimmed = piece.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
        if end >= chars.len() {
            break;
        }
        let mut next = end.saturating_sub(overlap).max(start + 1);
        // Advance to a word boundary so the next chunk starts cleanly.
        while next < end && next > start && !chars[next - 1].is_whitespace() {
            next += 1;
        }
        if next <= start {
            next = end;
        }
        if next >= end {
            next = end.saturating_sub(overlap).max(start + 1);
        }
        start = next;
    }
    out
}

/// Splits an oversized Markdown table along row boundaries, repeating the
/// header (and delimiter row) at the top of every resulting chunk. Very wide
/// single rows fall back to bounded text splitting so no chunk explodes.
fn split_oversized_table(text: &str, max_chars: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 2 || text.chars().count() <= max_chars {
        return split_oversized_text(text, max_chars, 0);
    }
    let header_end = if lines.len() > 1 && table_delimiter_row(lines[1]) {
        2
    } else {
        1
    };
    let header = lines[..header_end].join("\n");
    let header_chars = header.chars().count();
    if header_chars + 2 >= max_chars {
        return split_oversized_text(text, max_chars, 0);
    }
    let mut out: Vec<String> = Vec::new();
    let mut current = header.clone();
    let mut has_rows = false;
    for row in &lines[header_end..] {
        let row = row.trim_end();
        if row.trim().is_empty() {
            continue;
        }
        let row_chars = row.chars().count();
        if has_rows && current.chars().count() + 1 + row_chars > max_chars {
            out.push(current.trim().to_string());
            current = header.clone();
            has_rows = false;
        }
        if row_chars + header_chars + 1 > max_chars {
            if has_rows {
                out.push(current.trim().to_string());
                current = header.clone();
                has_rows = false;
            }
            let budget = max_chars.saturating_sub(header_chars + 1).max(200);
            for piece in split_oversized_text(row, budget, 0) {
                let mut chunk = header.clone();
                chunk.push('\n');
                chunk.push_str(&piece);
                out.push(chunk.trim().to_string());
            }
            continue;
        }
        current.push('\n');
        current.push_str(row);
        has_rows = true;
    }
    if has_rows {
        out.push(current.trim().to_string());
    }
    if out.is_empty() {
        out.push(text.trim().to_string());
    }
    out
}

/// Heading-aware, title-anchored chunker targeting clean ~300–500 token
/// chunks (~1,200–1,900 chars). Markdown is cleaned first (web/Wikipedia
/// chrome stripped). Headings are never emitted standalone — each heading is
/// merged into the start of its following prose chunk — fenced code blocks
/// stay intact, oversized paragraphs and giant tables are split safely, and
/// every chunk carries its active Markdown heading breadcrumb (H1 > H2 > H3 …).
pub fn split_into_sections(content: &str, title: &str) -> Vec<BlockChunk> {
    let cleaned = clean_markdown_for_embedding(content);
    let mut chunks: Vec<RawBlock> = Vec::new();
    for raw in collect_raw_blocks(&cleaned) {
        let text_len = raw.text.chars().count();
        if raw.atomic && text_len > OVERSIZED_BLOCK_CHARS && raw.text.contains('|') {
            // Separate any leading heading prefix from the table body so the
            // header row is repeated correctly on every split chunk.
            let mut prefix_lines: Vec<&str> = Vec::new();
            let mut body_lines: Vec<&str> = Vec::new();
            for line in raw.text.lines() {
                if body_lines.is_empty() && markdown_heading(line).is_some() {
                    prefix_lines.push(line);
                } else {
                    body_lines.push(line);
                }
            }
            let prefix = prefix_lines.join("\n");
            let prefix_chars = prefix.chars().count();
            let body = body_lines.join("\n");
            let budget = OVERSIZED_BLOCK_CHARS.saturating_sub(prefix_chars + 1).max(400);
            let pieces = if prefix.is_empty() {
                split_oversized_table(&body, OVERSIZED_BLOCK_CHARS)
            } else {
                split_oversized_table(&body, budget)
            };
            for piece in pieces {
                if piece.trim().is_empty() {
                    continue;
                }
                let text = if prefix.is_empty() {
                    piece
                } else {
                    format!("{prefix}\n{piece}")
                };
                chunks.push(RawBlock {
                    text,
                    heading_path: raw.heading_path.clone(),
                    atomic: true,
                });
            }
        } else if !raw.atomic && text_len > OVERSIZED_BLOCK_CHARS {
            for piece in split_oversized_text(
                &raw.text,
                OVERSIZED_BLOCK_CHARS,
                OVERSIZED_BLOCK_OVERLAP,
            ) {
                if !piece.trim().is_empty() {
                    chunks.push(RawBlock {
                        text: piece,
                        heading_path: raw.heading_path.clone(),
                        atomic: false,
                    });
                }
            }
        } else {
            chunks.push(raw);
        }
    }

    // Never let a heading-only fragment survive.
    let chunks = merge_heading_only_blocks(chunks);

    // Merge adjacent non-atomic prose blocks from the same section up to the
    // target chunk size (~300–500 tokens). Code blocks and tables stay intact.
    let mut merged: Vec<RawBlock> = Vec::with_capacity(chunks.len());
    for block in chunks {
        let can_merge = merged.last().is_some_and(|previous| {
            !previous.atomic
                && !block.atomic
                && previous.heading_path == block.heading_path
                && previous.text.chars().count() + block.text.chars().count() + 1
                    <= TARGET_CHUNK_CHARS
        });
        if let Some(previous) = merged.last_mut().filter(|_| can_merge) {
            previous.text.push('\n');
            previous.text.push_str(&block.text);
        } else {
            merged.push(block);
        }
    }

    // Cap pathological notes by merging neighbours.
    while merged.len() > MAX_BLOCKS_PER_NOTE {
        let mut next: Vec<RawBlock> = Vec::with_capacity(merged.len() / 2 + 1);
        let mut iter = merged.into_iter();
        while let Some(a) = iter.next() {
            match iter.next() {
                Some(b) => {
                    let mut combined = a.text;
                    combined.push('\n');
                    combined.push_str(&b.text);
                    next.push(RawBlock {
                        text: combined,
                        heading_path: a.heading_path,
                        atomic: false,
                    });
                }
                None => next.push(a),
            }
        }
        merged = next;
    }

    merged
        .into_iter()
        .enumerate()
        .map(|(index, block)| {
            let id = existing_anchor(&block.text).unwrap_or_else(|| {
                let input = gemma::document_input(title, &block.heading_path, &block.text);
                format!("block-{:08x}-{}", fnv1a32(input.as_bytes()), index)
            });
            BlockChunk {
                id,
                text: block.text,
                heading_path: block.heading_path,
            }
        })
        .collect()
}

/// Compatibility wrapper returning `(block_id, text)` pairs.
#[allow(dead_code)] // public compatibility wrapper used by tests/callers
pub fn split_into_blocks(content: &str) -> Vec<(String, String)> {
    split_into_sections(content, "")
        .into_iter()
        .map(|chunk| (chunk.id, chunk.text))
        .collect()
}

// ---------------------------------------------------------------------------
// Chunk-to-chunk MaxSim + BM25 lexical RRF scoring
// ---------------------------------------------------------------------------

/// Dense chunk-to-chunk match statistics between two notes.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkPairScore {
    /// Highest-scoring chunk pair cosine similarity.
    pub max_sim: f32,
    /// Mean of the top-3 highest-scoring distinct chunk pairs (or all
    /// available pairs when fewer than three exist).
    pub top3_mean: f32,
    /// `0.55 * max_sim + 0.45 * top3_mean`.
    pub dense_score: f32,
    pub best_query_index: Option<usize>,
    pub best_candidate_index: Option<usize>,
}

/// Scores Note A vs Note B by exactly comparing every selected chunk of Note A
/// against every chunk of Note B (chunk × chunk cosine similarity).
pub fn chunk_pair_score(
    query_vectors: &[Vec<f32>],
    candidate_vectors: &[Vec<f32>],
) -> ChunkPairScore {
    if query_vectors.is_empty() || candidate_vectors.is_empty() {
        return ChunkPairScore {
            max_sim: 0.0,
            top3_mean: 0.0,
            dense_score: 0.0,
            best_query_index: None,
            best_candidate_index: None,
        };
    }
    let mut pairs: Vec<(f32, usize, usize)> =
        Vec::with_capacity(query_vectors.len().saturating_mul(candidate_vectors.len()));
    for (query_index, query) in query_vectors.iter().enumerate() {
        for (candidate_index, candidate) in candidate_vectors.iter().enumerate() {
            let similarity = cosine_similarity(query, candidate).clamp(0.0, 1.0);
            pairs.push((similarity, query_index, candidate_index));
        }
    }
    pairs.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    let max_sim = pairs[0].0;
    let take = pairs.len().min(3);
    let top3_mean = pairs[..take].iter().map(|(score, _, _)| *score).sum::<f32>() / take as f32;
    let dense_score = (0.55 * max_sim + 0.45 * top3_mean).clamp(0.0, 1.0);
    ChunkPairScore {
        max_sim,
        top3_mean,
        dense_score,
        best_query_index: Some(pairs[0].1),
        best_candidate_index: Some(pairs[0].2),
    }
}

/// One salient keyword/phrase extracted from a note for BM25 lexical search.
#[derive(Clone, Debug, PartialEq)]
pub struct SalientTerm {
    pub text: String,
    pub weight: f32,
}

fn stop_words() -> &'static HashSet<&'static str> {
    static STOP: OnceLock<HashSet<&'static str>> = OnceLock::new();
    STOP.get_or_init(|| {
        [
            "the", "and", "for", "with", "that", "this", "from", "into", "note", "notes",
            "untitled", "chapter", "section", "page", "part", "of", "in", "to", "a", "an",
            "is", "was", "were", "are", "be", "been", "being", "am", "by", "as", "on", "at",
            "or", "but", "if", "then", "than", "so", "such", "his", "her", "their", "its",
            "it", "he", "she", "they", "we", "you", "your", "our", "my", "me", "him", "them",
            "us", "i", "which", "who", "whom", "whose", "also", "not", "had", "has", "have",
            "into", "over", "under", "after", "before", "may", "can", "could", "should",
            "would", "will", "one", "two", "first", "new", "more", "most", "other", "some",
            "only", "when", "where", "while", "during", "between", "through", "about",
            "against", "because", "both", "each", "few", "many", "much", "very", "there",
            "here", "what", "all", "any", "no", "nor", "up", "out", "off", "down", "again",
            "further", "once", "same", "too", "do", "does", "did", "doing", "now", "use",
            "used", "using", "known", "often", "well", "see", "also", "however", "although",
            "though", "within", "without", "upon", "among", "across", "since", "until",
            "while", "where", "why", "how", "who", "whom", "whose", "what", "whether",
            "there", "then", "thus", "hence", "therefore", "also", "very", "just", "like",
            "made", "make", "makes", "many", "much", "more", "most", "less", "least",
            "wikipedia", "jump", "content", "main", "menu", "toggle", "table", "contents",
            "languages", "search", "donate", "create", "account", "log", "appearance",
            "move", "sidebar", "hide", "free", "encyclopedia", "edit", "citation", "needed",
            "source", "url", "retrieved", "archived", "references", "external", "links",
        ]
        .into_iter()
        .collect()
    })
}

fn is_stop_word(word: &str) -> bool {
    stop_words().contains(word.to_ascii_lowercase().as_str())
}

/// Lowercases and reduces punctuation to single spaces for phrase-overlap
/// matching that is insensitive to Markdown/hyphenation differences.
pub fn normalize_for_match(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn catalog_id_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\b\p{Lu}{2,6}[- ]?\d{1,5}[A-Za-z0-9-]*\b")
            .expect("valid catalog id regex")
    })
}

fn capitalized_phrase_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\b\p{Lu}\p{L}*(?:\s+\p{Lu}\p{L}*){1,4}\b")
            .expect("valid capitalized phrase regex")
    })
}

fn capitalized_word_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\b\p{Lu}\p{L}{2,}\b").expect("valid capitalized word regex")
    })
}

fn word_token_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"[\p{L}\p{N}][\p{L}\p{N}'’-]*").expect("valid word token regex")
    })
}

const PHRASE_LEADING_STOP_WORDS: &[&str] = &[
    "the", "a", "an", "in", "on", "at", "by", "for", "from", "to", "of", "and", "but", "or",
    "as", "when", "while", "after", "before", "during", "this", "that", "these", "those", "it",
    "he", "she", "they", "we", "his", "her", "their", "its", "also", "however", "although",
];

fn trim_phrase_leading_stop_words(phrase: &str) -> String {
    let words: Vec<&str> = phrase.split_whitespace().collect();
    let mut start = 0usize;
    while start + 1 < words.len()
        && PHRASE_LEADING_STOP_WORDS
            .iter()
            .any(|stop| words[start].eq_ignore_ascii_case(stop))
    {
        start += 1;
    }
    words[start..].join(" ")
}

fn push_salient_term(
    map: &mut HashMap<String, SalientTerm>,
    order: &mut Vec<String>,
    text: &str,
    weight: f32,
) {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return;
    }
    let key = normalize_for_match(&cleaned);
    if key.is_empty() || key.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return;
    }
    if key.split_whitespace().count() == 1 && is_stop_word(&key) {
        return;
    }
   match map.get_mut(&key) {
        Some(existing) => {
            if weight > existing.weight {
                existing.weight = weight;
                existing.text = cleaned;
            }
        }
        None => {
            order.push(key.clone());
            map.insert(key, SalientTerm { text: cleaned, weight });
        }
    }
}

fn push_title_entity_part(parts: &mut Vec<String>, part: &str) {
    let normalized = normalize_for_match(part);
    if normalized.is_empty() {
        return;
    }
    let alnum = normalized.chars().filter(|c| c.is_alphanumeric()).count();
    let words = normalized.split_whitespace().count();
    let generic_single = words == 1 && (alnum < 4 || is_stop_word(&normalized));
    if alnum >= 3 && !generic_single && !parts.contains(&normalized) {
        parts.push(normalized);
    }
}

fn title_entity_parts(title: &str) -> Vec<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut parts: Vec<String> = Vec::new();
    for piece in trimmed.split(|c: char| matches!(c, ',' | ';' | ':' | '|' | '/' | '–' | '—')) {
        let piece = piece.trim();
        if piece.split_whitespace().count() >= 2 || catalog_id_regex().find(piece).is_some() {
            push_title_entity_part(&mut parts, piece);
        }
    }
    for catalog in catalog_id_regex().find_iter(trimmed) {
        push_title_entity_part(&mut parts, catalog.as_str());
    }
    for phrase in capitalized_phrase_regex().find_iter(trimmed) {
        let trimmed_phrase = trim_phrase_leading_stop_words(phrase.as_str());
        if trimmed_phrase.split_whitespace().count() >= 2 {
            push_title_entity_part(&mut parts, &trimmed_phrase);
        }
    }
    for word in capitalized_word_regex().find_iter(trimmed) {
        if !is_stop_word(word.as_str()) {
            push_title_entity_part(&mut parts, word.as_str());
        }
    }
    // Whole title as a last resort for multi-word names.
    if parts.is_empty() && trimmed.split_whitespace().count() >= 2 {
        push_title_entity_part(&mut parts, trimmed);
    }
    parts
}

fn phrase_occurs_in(haystack_padded: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack_padded.contains(&format!(" {needle} "))
}

fn title_entity_hit(
    query_title: &str,
    candidate_title: &str,
    query_norm: &str,
    candidate_norm: &str,
) -> bool {
    let query_padded = format!(" {query_norm} ");
    let candidate_padded = format!(" {candidate_norm} ");
    let query_parts = title_entity_parts(query_title);
    let candidate_parts = title_entity_parts(candidate_title);
    let query_in_candidate = query_parts
        .iter()
        .any(|part| phrase_occurs_in(&candidate_padded, part));
    let candidate_in_query = candidate_parts
        .iter()
        .any(|part| phrase_occurs_in(&query_padded, part));
    query_in_candidate || candidate_in_query
}

/// Extracts salient keywords and proper-noun phrases from a note's title and
/// cleaned text: proper nouns, capitalized multi-word names, alphanumeric
/// catalog IDs (for example `BWV 110`), and top term-frequency words.
pub fn extract_salient_terms_weighted(title: &str, cleaned_body: &str) -> Vec<SalientTerm> {
    let mut map: HashMap<String, SalientTerm> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let title = title.trim();

    // Title phrases (split on separators such as "Unser Mund …, BWV 110").
    for piece in title.split(|c: char| matches!(c, ',' | ';' | ':' | '|' | '/' | '–' | '—')) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let normalized = normalize_for_match(piece);
        if normalized.is_empty() {
            continue;
        }
        let has_catalog = catalog_id_regex().find(piece).is_some();
        if piece.split_whitespace().count() >= 2 {
            push_salient_term(&mut map, &mut order, piece, 2.8);
        }
        if has_catalog {
            for catalog in catalog_id_regex().find_iter(piece) {
                push_salient_term(&mut map, &mut order, catalog.as_str(), 3.2);
            }
        }
    }
    for catalog in catalog_id_regex().find_iter(title) {
        push_salient_term(&mut map, &mut order, catalog.as_str(), 3.2);
    }
    for phrase in capitalized_phrase_regex().find_iter(title) {
        let trimmed = trim_phrase_leading_stop_words(phrase.as_str());
        if trimmed.split_whitespace().count() >= 2 {
            push_salient_term(&mut map, &mut order, &trimmed, 3.0);
        }
    }
    for word in capitalized_word_regex().find_iter(title) {
        if !is_stop_word(word.as_str()) {
            push_salient_term(&mut map, &mut order, word.as_str(), 2.5);
        }
    }

    // Catalog IDs anywhere in the cleaned body.
    for catalog in catalog_id_regex().find_iter(cleaned_body) {
        push_salient_term(&mut map, &mut order, catalog.as_str(), 3.2);
    }
    // Capitalized multi-word proper-noun phrases.
    for phrase in capitalized_phrase_regex().find_iter(cleaned_body) {
        let trimmed = trim_phrase_leading_stop_words(phrase.as_str());
        let words: Vec<&str> = trimmed.split_whitespace().collect();
        if words.len() >= 2 {
            push_salient_term(&mut map, &mut order, &trimmed, 3.0);
        } else if let Some(single) = words.first() {
            if !is_stop_word(single) {
                push_salient_term(&mut map, &mut order, single, 2.0);
            }
        }
    }
    // Proper-noun singletons: in the title, repeated, or mid-sentence.
    let mut singleton_stats: HashMap<String, (String, usize, usize)> = HashMap::new();
    for word in capitalized_word_regex().find_iter(cleaned_body) {
        let raw = word.as_str();
        if is_stop_word(raw) {
            continue;
        }
        let key = raw.to_lowercase();
        let before = &cleaned_body[..word.start()];
        let preceded_by_sentence_break = before
            .chars()
            .rev()
            .find(|c| !c.is_whitespace() && !matches!(c, '#' | '>' | '-' | '*' | '"' | '\''))
            .is_none_or(|c| matches!(c, '.' | '!' | '?' | ':' | ';'));
        let entry = singleton_stats
            .entry(key)
            .or_insert_with(|| (raw.to_string(), 0, 0));
        entry.1 += 1;
        if !preceded_by_sentence_break {
            entry.2 += 1;
        }
    }
    for (key, (spelling, count, mid_sentence)) in &singleton_stats {
        let in_title = normalize_for_match(title).split_whitespace().any(|word| word == *key);
        if in_title || *count >= 2 || *mid_sentence > 0 {
            push_salient_term(&mut map, &mut order, spelling, 2.0);
        }
    }

    // Top term-frequency keywords (frequency across title + cleaned body).
    let mut counts: HashMap<String, usize> = HashMap::new();
    for token in word_token_regex().find_iter(cleaned_body) {
        let lower = token.as_str().to_lowercase();
        if lower.chars().count() < 3 || is_stop_word(&lower) {
            continue;
        }
        if lower.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        *counts.entry(lower).or_insert(0) += 1;
    }
    for token in word_token_regex().find_iter(title) {
        let lower = token.as_str().to_lowercase();
        if lower.chars().count() < 3 || is_stop_word(&lower) {
            continue;
        }
        *counts.entry(lower).or_insert(0) += 2;
    }
    let mut ranked_terms: Vec<(String, usize)> = counts.into_iter().collect();
    ranked_terms.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (token, count) in ranked_terms.into_iter().take(12) {
        let weight = 1.0 + (count.min(5) as f32 * 0.25);
        push_salient_term(&mut map, &mut order, &token, weight);
    }

    let mut terms: Vec<SalientTerm> = order
        .into_iter()
        .filter_map(|key| map.remove(&key))
        .collect();
    terms.sort_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase()))
    });
    terms.truncate(16);
    terms
}

/// Public convenience wrapper returning just the salient term strings.
#[allow(dead_code)]
pub fn extract_salient_terms(title: &str, cleaned_body: &str) -> Vec<String> {
    extract_salient_terms_weighted(title, cleaned_body)
        .into_iter()
        .map(|term| term.text)
        .collect()
}

/// Fraction of weighted query salient terms occurring in `candidate_text`
/// (normalized phrase containment).
pub fn lexical_overlap_score(terms: &[SalientTerm], candidate_text: &str) -> f32 {
    if terms.is_empty() {
        return 0.0;
    }
    let normalized = normalize_for_match(candidate_text);
    if normalized.is_empty() {
        return 0.0;
    }
    let padded = format!(" {normalized} ");
    let mut total = 0.0f32;
    let mut matched = 0.0f32;
    for term in terms {
        total += term.weight;
        let needle = normalize_for_match(&term.text);
        if phrase_occurs_in(&padded, &needle) {
            matched += term.weight;
        }
    }
    if total <= 0.0 {
        0.0
    } else {
        (matched / total).clamp(0.0, 1.0)
    }
}

/// Reciprocal Rank Fusion of dense and BM25 ranks. Returns `(rrf, rrf_norm)`
/// where `rrf_norm` is normalized to `0..=1` (`1.0` when both signals rank the
/// candidate first).
pub fn rrf_score(dense_rank: Option<usize>, bm25_rank: Option<usize>) -> (f32, f32) {
    let mut rrf = 0.0f32;
    if let Some(rank) = dense_rank {
        rrf += RRF_DENSE_WEIGHT / (RRF_RANK_CONSTANT + rank.max(1) as f32);
    }
    if let Some(rank) = bm25_rank {
        rrf += RRF_BM25_WEIGHT / (RRF_RANK_CONSTANT + rank.max(1) as f32);
    }
    let max_rrf = 1.0 / (RRF_RANK_CONSTANT + 1.0);
    (rrf, (rrf / max_rrf).clamp(0.0, 1.0))
}

/// Calibrated final similarity in `0.0..=1.0`: lifts candidates that have BOTH
/// strong chunk similarity and lexical entity overlap while keeping strong
/// pure-dense or strong exact-entity pairs above the `0.48` default threshold.
pub fn calibrate_match_score(dense_score: f32, lexical_score: f32, rrf_norm: f32) -> f32 {
    let dense = dense_score.clamp(0.0, 1.0);
    let lexical = lexical_score.clamp(0.0, 1.0);
    let rrf_norm = rrf_norm.clamp(0.0, 1.0);
    let combined = 0.65 * dense + 0.35 * lexical + 0.12 * dense.min(lexical);
    let rrf_bonus = 0.04 * rrf_norm;
    (combined + rrf_bonus)
        .max(dense + 0.02 * rrf_norm)
        .max(0.70 * lexical + 0.02 * rrf_norm)
        .clamp(0.0, 1.0)
}

#[derive(Clone, Debug)]
struct QueryChunk {
    #[allow(dead_code)]
    block_id: Option<String>,
    #[allow(dead_code)]
    text: String,
    vector: Vec<f32>,
}

struct CandidateEvaluation {
    note_id: String,
    title: String,
    tags: HashSet<String>,
    dense_score: f32,
    lexical_score: f32,
    bm25_rank: Option<usize>,
    best_block_id: Option<String>,
}

/// Ranks candidate notes for `note_id` using exact chunk-to-chunk MaxSim /
/// top-3 dense scoring, FTS5 BM25 lexical retrieval, and Reciprocal Rank
/// Fusion with a calibrated final similarity score.
#[allow(clippy::too_many_arguments)]
fn rank_related(
    conn: &Connection,
    note_id: &str,
    query_title: &str,
    query_cleaned: &str,
    query_chunks: &[QueryChunk],
    blocks: &impl Lookup,
    index: &impl Lookup,
    top_k: usize,
    min_similarity: f32,
    query_tags: &HashSet<String>,
) -> Result<Vec<SemanticMatch>, String> {
    if top_k == 0 || query_chunks.is_empty() {
        return Ok(Vec::new());
    }
    let candidate_k = top_k.max(8).saturating_mul(4);

    // 1. Dense candidate discovery over block and note vectors.
    let queries: Vec<&[f32]> = query_chunks.iter().map(|c| c.vector.as_slice()).collect();
    let mut dense_approx: HashMap<String, f32> = HashMap::new();
    let block_hits = blocks
        .block_hits(conn, &queries, candidate_k, Some(note_id))?
        .into_iter()
        .map(|hit| (hit.note_id, hit.score));
    let note_hits = index
        .note_hits(conn, &queries, candidate_k.max(8), Some(note_id))?
        .into_iter()
        .map(|hit| (hit.note_id, hit.score));
    for (candidate, score) in block_hits.chain(note_hits) {
        let entry = dense_approx.entry(candidate).or_insert(0.0);
        if score > *entry {
            *entry = score;
        }
    }

    let mut lap = crate::engine::laps::Lap::start();
    // 2. BM25 lexical candidates from salient terms/phrases.
    let salient_terms = extract_salient_terms_weighted(query_title, query_cleaned);
    let salient_strings: Vec<String> = salient_terms
        .iter()
        .map(|term| term.text.clone())
        .collect();
    // A note outside the index has no vault to search.
    let vault: Option<String> = conn
        .query_row(
            "SELECT vault_id FROM knowledge_notes WHERE path=?1",
            [note_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let bm25_hits = match vault {
        Some(vault) => crate::knowledge::search::keyword_candidates(
            conn,
            &vault,
            &salient_strings,
            note_id,
            MAX_BM25_CANDIDATES.max(candidate_k.min(200)),
        )
        .unwrap_or_default(),
        None => Vec::new(),
    };
    let mut bm25_rank: HashMap<String, usize> = HashMap::new();
    for (position, hit) in bm25_hits.iter().enumerate() {
        bm25_rank.entry(hit.clone()).or_insert(position + 1);
    }

    lap.mark("keywords");
    // 3. Union of dense and lexical candidates, bounded for exact reranking.
    let mut dense_candidates: Vec<String> = dense_approx.keys().cloned().collect();
    dense_candidates.sort_by(|a, b| {
        dense_approx[b]
            .total_cmp(&dense_approx[a])
            .then_with(|| a.cmp(b))
    });
    dense_candidates.truncate(MAX_RERANK_CANDIDATES);
    let mut candidates: Vec<String> = dense_candidates;
    let mut seen_candidates: HashSet<String> = candidates.iter().cloned().collect();
    for hit in &bm25_hits {
        if seen_candidates.insert(hit.clone()) {
            candidates.push(hit.clone());
        }
    }

    for neighbour in tag_neighbours(conn, note_id)? {
        if seen_candidates.insert(neighbour.clone()) {
            candidates.push(neighbour);
        }
    }

    let excluded = excluded_note_ids(conn, note_id, "semantic")?;
    let query_vectors: Vec<Vec<f32>> = query_chunks
        .iter()
        .map(|chunk| chunk.vector.clone())
        .collect();
    let query_norm = normalize_for_match(&format!("{query_title}\n{query_cleaned}"));

    // 4. Exact chunk × chunk reranking plus lexical calibration.
    let mut evaluations: Vec<CandidateEvaluation> = Vec::new();
    candidates.retain(|candidate| {
        candidate != note_id && !excluded.contains(candidate) && !is_empty_note(conn, candidate)
    });
    let texts = cleaned_files(&candidates);
    for (candidate, text) in candidates.into_iter().zip(texts) {
        // No file: the note is gone from disk.
        let Some(candidate_cleaned) = text else {
            continue;
        };
        let mut candidate_block_ids: Vec<Option<String>> = Vec::new();
        let mut candidate_vectors: Vec<Vec<f32>> = Vec::new();
        for (block_id, vector) in blocks.chunks_for_note(conn, &candidate)? {
            candidate_block_ids.push(Some(block_id));
            candidate_vectors.push(vector);
        }
        if candidate_vectors.is_empty() {
            if let Some(vector) = index.vector_for(conn, &candidate)? {
                candidate_block_ids.push(None);
                candidate_vectors.push(vector);
            }
        }
        if candidate_vectors.is_empty() {
            continue;
        }
        let pair_score = chunk_pair_score(&query_vectors, &candidate_vectors);
        let best_block_id = pair_score
            .best_candidate_index
            .and_then(|position| candidate_block_ids.get(position).cloned().flatten());

        let candidate_title = note_title(conn, &candidate);
        let candidate_combined = format!("{candidate_title}\n{candidate_cleaned}");
        let candidate_norm = normalize_for_match(&candidate_combined);

        let overlap = lexical_overlap_score(&salient_terms, &candidate_combined);
        let rank_bm25 = bm25_rank.get(&candidate).copied();
        let bm25_signal = rank_bm25
            .map(|rank| 1.0 / (1.0 + 0.35 * rank.saturating_sub(1) as f32))
            .unwrap_or(0.0);
        let entity_hit = title_entity_hit(query_title, &candidate_title, &query_norm, &candidate_norm);
        let mut lexical_score = (0.65 * overlap + 0.35 * bm25_signal).clamp(0.0, 1.0);
        if entity_hit {
            lexical_score = (lexical_score + 0.35).min(1.0);
        }
        let candidate_tags = tags_for_note(conn, &candidate);

        evaluations.push(CandidateEvaluation {
            note_id: candidate,
            title: candidate_title,
            tags: candidate_tags,
            dense_score: pair_score.dense_score,
            lexical_score,
            bm25_rank: rank_bm25,
            best_block_id,
        });
    }

    lap.mark("rerank");
    // 5. Dense ranks + RRF blend + calibrated threshold.
    let mut dense_order: Vec<usize> = (0..evaluations.len()).collect();
    dense_order.sort_by(|&a, &b| {
        evaluations[b]
            .dense_score
            .total_cmp(&evaluations[a].dense_score)
            .then_with(|| evaluations[a].note_id.cmp(&evaluations[b].note_id))
    });
    let mut dense_rank: Vec<usize> = vec![0; evaluations.len()];
    for (position, &index) in dense_order.iter().enumerate() {
        dense_rank[index] = position + 1;
    }

    let mut matches: Vec<SemanticMatch> = Vec::new();
    for (index, evaluation) in evaluations.into_iter().enumerate() {
        let (_rrf, rrf_norm) = rrf_score(Some(dense_rank[index]), evaluation.bm25_rank);
        let mut score =
            calibrate_match_score(evaluation.dense_score, evaluation.lexical_score, rrf_norm);
        score = (score
            + title_tag_boost(
                query_title,
                query_tags,
                &evaluation.title,
                &evaluation.tags,
            ))
        .clamp(0.0, 1.0);
        if score < min_similarity {
            continue;
        }
        matches.push(SemanticMatch {
            note_id: evaluation.note_id,
            score,
            matched_text: None,
            matched_block_id: evaluation.best_block_id,
        });
    }
    matches.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.note_id.cmp(&b.note_id)));
    matches.truncate(top_k);

    let keys: Vec<(String, String)> = matches
        .iter()
        .filter_map(|m| {
            m.matched_block_id
                .as_ref()
                .map(|block_id| (m.note_id.clone(), block_id.clone()))
        })
        .collect();
    if !keys.is_empty() {
        let texts = block_texts(conn, &keys)?;
        for m in matches.iter_mut() {
            if let Some(block_id) = &m.matched_block_id {
                m.matched_text = texts.get(&(m.note_id.clone(), block_id.clone())).cloned();
            }
        }
    }
    Ok(matches)
}

// ---------------------------------------------------------------------------
// Storage helpers / model runtime
// ---------------------------------------------------------------------------

fn known_model(conn: &Connection, path: &str, kind: &str, signature: &str) -> bool {
    conn.query_row(
        "SELECT model FROM knowledge_embedding_provenance WHERE path=?1 AND kind=?2",
        params![path, kind],
        |r| r.get::<_, String>(0),
    )
    .map(|model| model == signature && !signature.ends_with(":unversioned"))
    .unwrap_or(false)
}

/// Which provenance row speaks for a note's blocks: `block` (f32 rows, also
/// what an older build writes) when present, else `block_i8`.
fn block_kind(conn: &Connection, path: &str) -> &'static str {
    let f32_rows = conn
        .prepare_cached(
            "SELECT 1 FROM knowledge_embedding_provenance WHERE path=?1 AND kind='block'",
        )
        .and_then(|mut stmt| stmt.exists([path]))
        .unwrap_or(false);
    if f32_rows {
        "block"
    } else {
        "block_i8"
    }
}

/// Rows examined per purge transaction, so saving is never blocked for long.
const PURGE_BATCH: i64 = 5_000;

/// Deletes the rows of `table` matching `condition` (which uses `?3` for the
/// model signature), one short transaction per `batch` rows.
fn delete_in_batches(
    conn: &Connection,
    table: &str,
    condition: &str,
    signature: &str,
    batch: i64,
) -> Result<usize, String> {
    let end = format!("SELECT rowid FROM {table} WHERE rowid > ?1 ORDER BY rowid LIMIT 1 OFFSET ?2");
    let delete = format!("DELETE FROM {table} WHERE rowid > ?1 AND rowid <= ?2 AND {condition}");
    let mut after = i64::MIN;
    let mut removed = 0;
    loop {
        let tx = crate::db::begin_immediate(conn)?;
        let last: Option<i64> = tx
            .query_row(&end, params![after, batch - 1], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        removed += tx
            .execute(&delete, params![after, last.unwrap_or(i64::MAX), signature])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        match last {
            Some(last) => after = last,
            None => return Ok(removed),
        }
    }
}

/// Deletes vectors and provenance of other models. Vector tables go first: they
/// are judged by the provenance rows.
fn purge_stale_embeddings(conn: &Connection, signature: &str) -> Result<usize, String> {
    purge_stale_in_batches(conn, signature, PURGE_BATCH)
}

fn purge_stale_in_batches(conn: &Connection, signature: &str, batch: i64) -> Result<usize, String> {
    let mut removed = 0;
    for (table, kind) in [
        ("embeddings", "note"),
        ("block_embeddings", "block"),
        ("block_vectors_i8", "block_i8"),
    ] {
        let condition = format!(
            "NOT EXISTS (SELECT 1 FROM knowledge_embedding_provenance p
               WHERE p.path={table}.note_id AND p.kind='{kind}' AND p.model=?3)"
        );
        removed += delete_in_batches(conn, table, &condition, signature, batch)?;
    }
    delete_in_batches(conn, "knowledge_chunk_blocks", "model != ?3", signature, batch)?;
    removed += delete_in_batches(
        conn,
        "knowledge_embedding_provenance",
        "kind IN ('note','block','block_i8') AND model != ?3",
        signature,
        batch,
    )?;
    Ok(removed)
}

/// The purge scans every stored vector, so it runs once per model change.
fn purge_on_model_change(conn: &Connection, signature: &str) -> Result<usize, String> {
    let recorded: Option<String> = conn
        .query_row(
            "SELECT cursor FROM maintenance_state WHERE vault_id='' AND task='semantic_model'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    if recorded.as_deref() == Some(signature) {
        return Ok(0);
    }
    let removed = purge_stale_embeddings(conn, signature)?;
    conn.execute(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES ('','semantic_model','done',?1,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           cursor=excluded.cursor,updated_at=excluded.updated_at",
        [signature],
    )
    .map_err(|e| e.to_string())?;
    Ok(removed)
}

/// Whether a hand-anchored block still has the text it was embedded from.
fn anchor_unchanged(conn: &Connection, path: &str, chunk: &BlockChunk) -> bool {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM knowledge_chunk_blocks b
           JOIN knowledge_notes n ON n.id=b.note_id
           WHERE n.path=?1 AND b.chunk_id=?2 AND b.input_hash=?3)",
    )
    .and_then(|mut stmt| {
        stmt.query_row(
            params![path, chunk.id, crate::knowledge::blocks::hash(&chunk.text)],
            |r| r.get(0),
        )
    })
    .unwrap_or(false)
}

fn provenance(
    conn: &Connection,
    path: &str,
    kind: &str,
    content: &str,
    signature: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES (?1,?2,?3,?4)
         ON CONFLICT(path,kind) DO UPDATE SET hash=excluded.hash,model=excluded.model",
        params![
            path,
            kind,
            crate::knowledge::blocks::hash(content),
            signature
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// A note renamed or deleted while it was being embedded has lost the row its
/// vectors belong to. That is not an error: it is embedded under its new name.
fn unless_renamed(conn: &Connection, note_id: &str, stored: Result<(), String>) -> Result<(), String> {
    match stored {
        Err(e) if e.contains("FOREIGN KEY constraint failed") => {
            let listed: rusqlite::Result<bool> = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
                [note_id],
                |r| r.get(0),
            );
            if matches!(listed, Ok(false)) {
                Ok(())
            } else {
                Err(e)
            }
        }
        other => other,
    }
}
fn ensure_current(path: &str, content: &str) -> Result<(), String> {
    let actual = std::fs::read_to_string(path).map_err(|_| "Note was removed during inference")?;
    if actual != content {
        return Err("Note changed during inference; stale result discarded".into());
    }
    Ok(())
}

fn map_chunks(
    conn: &Connection,
    path: &str,
    chunks: &[(String, String)],
    signature: &str,
) -> Result<(), String> {
    let mut stmt = conn
        .prepare(
            "SELECT b.id,b.note_id,b.text FROM knowledge_blocks b
             JOIN knowledge_notes n ON n.id=b.note_id
             WHERE n.path=?1 AND n.deleted=0 AND b.deleted=0",
        )
        .map_err(|e| e.to_string())?;
    let blocks = stmt
        .query_map([path], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (chunk, text) in chunks {
        for (block, note, body) in &blocks {
            if text.contains(body) || body.contains(text) {
                tx.execute(
                    "INSERT OR REPLACE INTO knowledge_chunk_blocks(note_id,chunk_id,block_id,input_hash,model)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![
                        note,
                        chunk,
                        block,
                        crate::knowledge::blocks::hash(text),
                        signature
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

fn input_matches(
    conn: &Connection,
    path: &str,
    kind: &str,
    content: &str,
    signature: &str,
) -> bool {
    known_model(conn, path, kind, signature)
        && conn
            .query_row(
                "SELECT hash FROM knowledge_embedding_provenance WHERE path=?1 AND kind=?2",
                params![path, kind],
                |r| r.get::<_, String>(0),
            )
            .map(|hash| hash == crate::knowledge::blocks::hash(content))
            .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Legacy BGE fallback (structure layer only)
// ---------------------------------------------------------------------------

static BGE_FALLBACK: OnceLock<Mutex<Option<Result<Arc<TextEmbedding>, String>>>> = OnceLock::new();

fn bge_fallback_model(app: &tauri::AppHandle) -> Result<Arc<TextEmbedding>, String> {
    let cache = BGE_FALLBACK.get_or_init(|| Mutex::new(None));
    let mut guard = cache
        .lock()
        .map_err(|_| "BGE fallback cache is unavailable".to_string())?;
    if let Some(existing) = guard.as_ref() {
        return existing.clone();
    }
    let loaded = (|| -> Result<Arc<TextEmbedding>, String> {
        let cache_dir = crate::resolve_embedding_cache_dir(app)?;
        std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
        crate::verify_model_cache(&cache_dir)?;
        #[cfg(target_os = "windows")]
        initialize_windows_runtime()?;
        let options = InitOptions {
            model_name: EmbeddingModel::BGEBaseENV15Q,
            execution_providers: Default::default(),
            max_length: 512,
            cache_dir,
            show_download_progress: false,
            intra_op_threads: Some(1),
        };
        TextEmbedding::try_new(options)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    })();
    *guard = Some(loaded.clone());
    loaded
}

/// Embeds texts with the legacy BGE fallback (used only when EmbeddingGemma
/// cannot be loaded for the structure layer).
pub fn bge_fallback_embed(
    app: &tauri::AppHandle,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let model = bge_fallback_model(app)?;
    let mut out = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(BACKFILL_BATCH_SIZE) {
        out.extend(
            model
                .embed(chunk.to_vec(), Some(chunk.len()))
                .map_err(|e| e.to_string())?,
        );
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Model status command
// ---------------------------------------------------------------------------

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModelStatus {
    pub state: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
    pub dimensions: u32,
    pub context_tokens: u32,
    pub indexed_notes: u64,
    pub indexed_blocks: u64,
    pub message: String,
}

/// Reports shared EmbeddingGemma status + stored index counts without loading
/// or downloading the model.
#[tauri::command]
pub async fn get_embedding_model_status(
    app: tauri::AppHandle,
) -> Result<EmbeddingModelStatus, String> {
    crate::offload::read(move || get_embedding_model_status_blocking(app)).await
}

fn get_embedding_model_status_blocking(
    app: tauri::AppHandle,
) -> Result<EmbeddingModelStatus, String> {
    let availability =
        gemma::availability(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let source = availability.path.as_ref().map(|_| availability.source);
    let (state, dimensions, context_tokens, message) = match availability.state {
        "ready" => (
            "ready",
            gemma::DIMENSIONS as u32,
            gemma::CONTEXT_TOKENS,
            "Embedding model is ready.".to_string(),
        ),
        "downloading" => (
            "downloading",
            gemma::DIMENSIONS as u32,
            gemma::CONTEXT_TOKENS,
            availability.message,
        ),
        "invalid" => ("error", 0, 0, availability.message),
        _ => ("missing", 0, 0, availability.message),
    };
    let (indexed_notes, indexed_blocks) = match crate::knowledge::current(&app) {
        Ok(scope) => {
            let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let notes: i64 = conn
                .query_row(
                    "SELECT count(*) FROM embeddings e
                     JOIN knowledge_notes n ON n.path=e.note_id
                     WHERE n.vault_id=?1 AND n.deleted=0",
                    params![scope.vault_id],
                    |row| row.get(0),
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let blocks: i64 = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM block_embeddings b
                       JOIN knowledge_notes n ON n.path=b.note_id
                       WHERE n.vault_id=?1 AND n.deleted=0)
                     + (SELECT count(*) FROM block_vectors_i8 v
                       JOIN knowledge_notes n ON n.path=v.note_id
                       WHERE n.vault_id=?1 AND n.deleted=0
                         AND NOT EXISTS(SELECT 1 FROM block_embeddings b WHERE b.note_id=v.note_id))",
                    params![scope.vault_id],
                    |row| row.get(0),
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            (notes.max(0) as u64, blocks.max(0) as u64)
        }
        Err(_) => (0, 0),
    };
    Ok(EmbeddingModelStatus {
        state: state.into(),
        model: gemma::MODEL_ID.into(),
        source,
        dimensions,
        context_tokens,
        indexed_notes,
        indexed_blocks,
        message,
    })
}

/// Reports background embedding progress for the active vault.
#[tauri::command]
pub async fn get_embedding_progress(
    app: tauri::AppHandle,
) -> Result<crate::scale_events::EmbeddingProgress, String> {
    tauri::async_runtime::spawn_blocking(move || crate::engine::backfill::progress(&app))
        .await
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?
}

// ---------------------------------------------------------------------------
// ONNX runtime loading
// ---------------------------------------------------------------------------

/// Resolve only the runtime shipped with Prism, before any ort API access.
#[cfg(target_os = "windows")]
pub(crate) fn initialize_windows_runtime() -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let runtime = executable
        .parent()
        .ok_or("Executable directory unavailable")?
        .join("onnxruntime")
        .join("onnxruntime.dll");
    if !runtime.is_file() {
        return Err(format!(
            "Bundled ONNX Runtime missing at {}. Reinstall Prism to repair it.",
            runtime.display()
        ));
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    };
    let wide: Vec<u16> = runtime.as_os_str().encode_wide().chain(Some(0)).collect();
    let handle = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        return Err(format!(
            "Semantic engine could not load {}: {} (Windows error {}). The bundled runtime or one of its dependencies could not be loaded. Notes and settings remain available.",
            runtime.display(),
            error,
            error.raw_os_error().unwrap_or(0)
        ));
    }
    struct LoadedRuntime(windows_sys::Win32::Foundation::HMODULE);
    impl Drop for LoadedRuntime {
        fn drop(&mut self) {
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(self.0);
            }
        }
    }
    let _loaded = LoadedRuntime(handle);
    ort::init_from(runtime.to_string_lossy())
        .commit()
        .map_err(|e| e.to_string())
}

pub fn apply_embedding_runtime_config(
    state: &crate::AppState,
    config: &crate::config::RuntimeConfig,
) -> Result<(), String> {
    let engine = state
        .embeddings
        .lock()
        .map_err(|_| "Embedding engine is unavailable; restart Prism")?
        .as_ref()
        .cloned();
    match engine {
        Some(Ok(engine)) => engine.apply_runtime_config(config),
        Some(Err(error)) => Err(error),
        None => Ok(()),
    }?;
    // A changed thread count applies when the model is next loaded.
    gemma::discard_unless_threads(gemma::threads_for(
        config.linking.embedding_threads,
        gemma::physical_cores(),
    ));
    Ok(())
}

/// Contains third-party model-loader panics before they poison shared locks.
pub(crate) fn initialize_safely<T>(
    initialize: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(initialize)).unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .filter(|s| !s.trim().is_empty());
        let repair = if cfg!(debug_assertions) && cfg!(target_os = "macos") {
            "Rebuild the app with the prepared ONNX Runtime dylib (cargo build stages it next to the binary) or restore libonnxruntime.dylib beside the executable."
        } else if cfg!(debug_assertions) && cfg!(target_os = "windows") {
            "Rebuild the app or restore onnxruntime.dll beside the executable."
        } else if cfg!(debug_assertions) && cfg!(target_os = "linux") {
            "Rebuild Prism with cargo build --manifest-path src-tauri/Cargo.toml. Linux CPU builds link ONNX Runtime into the executable."
        } else if cfg!(debug_assertions) {
            "Rebuild Prism and verify its ONNX Runtime installation."
        } else {
            "Reinstall Prism to repair its bundled ONNX Runtime."
        };
        match detail {
            Some(d) => Err(format!("Semantic engine could not load ({d}). {repair} Notes and settings remain available.")),
            None => Err(format!("Semantic engine could not load. {repair} Notes and settings remain available.")),
        }
    })
}

#[cfg(test)]
#[path = "scale_tests.rs"]
mod scale_tests;

#[cfg(test)]
#[path = "gate_tests.rs"]
mod gate_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{save_block_embedding, save_note_embedding};

    #[derive(Clone, Debug)]
    struct BlockPoint {
        note_id: String,
        block_id: String,
        vector: Vec<f32>,
    }

    /// The production index over its own in-memory database.
    struct MemoryIndex {
        db: crate::db::Database,
        vectors: Arc<VectorIndex>,
    }

    impl MemoryIndex {
        fn new(dims: usize, fill: impl FnOnce(&Connection)) -> Self {
            let db = crate::db::Database::open(":memory:").unwrap();
            fill(&db.conn);
            let scope = Scope {
                root: String::new(),
                model: None,
                dims,
            };
            let vectors = VectorIndex::in_memory(&db.conn, scope).unwrap();
            MemoryIndex { db, vectors }
        }

        fn add_note(conn: &Connection, id: &str) {
            conn.execute(
                "INSERT OR IGNORE INTO notes (id,title,path,updated_at) VALUES (?1,?1,?1,0)",
                [id],
            )
            .unwrap();
        }
    }

    #[test]
    fn stored_vectors_are_read_without_loading_the_model() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let engine = EmbeddingEngine::on_demand(
            &db.conn,
            Box::new(|| panic!("the model was loaded")),
            &crate::config::RuntimeConfig::default(),
        )
        .unwrap();
        let _ = engine.find_related(&db.conn, "/vault/a.md", 8);
        let _ = engine.find_block_matches(&db.conn, "/vault/a.md", 8);
    }

    #[test]
    fn related_notes_say_the_index_is_building_instead_of_finding_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::path_util::path_id(&dir.path().join("a.md"));
        std::fs::write(&path, "A note long enough to have related notes. ".repeat(10)).unwrap();
        let index = MemoryIndex::new(8, |conn| {
            MemoryIndex::add_note(conn, &path);
            save_note_embedding(conn, &path, &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
        });
        let ask = || related_notes(&index.db.conn, &index.vectors, &path, 8, 0.0);
        assert_eq!(ask().unwrap().len(), 0);
        index.vectors.set_ready(false);
        assert_eq!(ask().unwrap_err(), INDEX_BUILDING);
    }

    struct BlockIndex(MemoryIndex);

    impl BlockIndex {
        fn build(points: Vec<BlockPoint>) -> Self {
            let dims = points.first().map_or(0, |p| p.vector.len());
            BlockIndex(MemoryIndex::new(dims, |conn| {
                for p in &points {
                    MemoryIndex::add_note(conn, &p.note_id);
                    save_block_embedding(conn, &p.note_id, &p.block_id, "", &p.vector).unwrap();
                }
            }))
        }

        fn search(
            &self,
            query: &[f32],
            limit: usize,
            exclude_note_id: Option<&str>,
        ) -> Vec<(String, String, f32)> {
            let mut hits = self
                .0
                .vectors
                .search_blocks(&self.0.db.conn, &[query], limit, exclude_note_id)
                .unwrap();
            hits.truncate(limit);
            hits.into_iter()
                .map(|h| (h.note_id, h.block_id, h.score))
                .collect()
        }
    }

    struct EmbeddingIndex(MemoryIndex);

    impl EmbeddingIndex {
        fn from_embeddings(entries: Vec<(String, Vec<f32>)>, _min_similarity: f32) -> Self {
            let dims = entries.first().map_or(0, |(_, v)| v.len());
            EmbeddingIndex(MemoryIndex::new(dims, |conn| {
                for (note_id, vector) in &entries {
                    MemoryIndex::add_note(conn, note_id);
                    save_note_embedding(conn, note_id, vector).unwrap();
                }
            }))
        }
    }

    /// Both wrappers answer from their own database, not the ranking one.
    macro_rules! lookup_own_database {
        ($name:ident) => {
            impl Lookup for $name {
                fn block_hits(
                    &self,
                    _: &Connection,
                    queries: &[&[f32]],
                    k: usize,
                    exclude: Option<&str>,
                ) -> Result<Vec<BlockHit>, String> {
                    self.0.vectors.block_hits(&self.0.db.conn, queries, k, exclude)
                }
                fn note_hits(
                    &self,
                    _: &Connection,
                    queries: &[&[f32]],
                    k: usize,
                    exclude: Option<&str>,
                ) -> Result<Vec<NoteHit>, String> {
                    self.0.vectors.note_hits(&self.0.db.conn, queries, k, exclude)
                }
                fn chunks_for_note(
                    &self,
                    _: &Connection,
                    note_id: &str,
                ) -> Result<Vec<(String, Vec<f32>)>, String> {
                    self.0.vectors.chunks_for_note(&self.0.db.conn, note_id)
                }
                fn vector_for(
                    &self,
                    _: &Connection,
                    note_id: &str,
                ) -> Result<Option<Vec<f32>>, String> {
                    self.0.vectors.vector_for(&self.0.db.conn, note_id)
                }
            }
        };
    }
    lookup_own_database!(BlockIndex);
    lookup_own_database!(EmbeddingIndex);

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_onnx_runtime_initializes_without_a_shared_library() {
        let model = fastembed::UserDefinedEmbeddingModel {
            onnx_file: vec![0xff],
            tokenizer_files: fastembed::TokenizerFiles {
                tokenizer_file: Vec::new(),
                config_file: Vec::new(),
                special_tokens_map_file: Vec::new(),
                tokenizer_config_file: Vec::new(),
            },
        };
        let error = TextEmbedding::try_new_from_user_defined(model, Default::default())
            .err()
            .expect("the native parser must reject the invalid ONNX model");
        assert!(
            error.to_string().contains("protobuf parsing failed"),
            "{error}"
        );
    }

    #[test]
    fn loader_panic_is_cached_without_poisoning_the_engine_slot() {
        let slot = Mutex::new(None::<Result<(), String>>);
        {
            let mut guard = slot.lock().unwrap();
            *guard = Some(initialize_safely(|| panic!("unloadable ONNX library")));
        }
        assert!(!slot.is_poisoned());
        assert!(slot.lock().unwrap().as_ref().unwrap().is_err());
    }

    #[test]
    fn loader_panic_details_and_repeated_failures_stay_errors() {
        let err =
            initialize_safely::<()>(|| panic!("dlopen libonnxruntime.dylib failed")).unwrap_err();
        assert!(
            err.contains("dlopen libonnxruntime.dylib failed"),
            "unexpected: {err}"
        );
        let attempts = Mutex::new(0);
        for _ in 0..3 {
            let retry = initialize_safely::<()>(|| {
                *attempts.lock().unwrap() += 1;
                panic!("An error occurred while attempting to load the ONNX Runtime binary");
            });
            assert!(retry.is_err(), "failed load must not escape the guard");
        }
        assert_eq!(*attempts.lock().unwrap(), 3);
    }

    #[test]
    fn poisoned_engine_slot_is_a_save_warning_not_a_panic() {
        let state = crate::AppState {
            linker: Mutex::new(None),
            db_path: Mutex::new(None),
            watcher_path: Mutex::new(None),
            watcher_stop: Mutex::new(None),
            embeddings: std::sync::Arc::new(Mutex::new(None)),
            embeddings_init: std::sync::Arc::new(Mutex::new(())),
            linker_cache: Mutex::new(None),
            dictionary_revision: std::sync::atomic::AtomicU64::new(0),
        };
        let slot = state.embeddings.clone();
        let _ = std::thread::spawn(move || {
            let _guard = slot.lock().unwrap();
            panic!("loader failed");
        })
        .join();
        assert!(
            apply_embedding_runtime_config(&state, &crate::config::RuntimeConfig::default())
                .is_err()
        );
    }

    #[test]
    fn split_into_blocks_caps_pathological_notes() {
        let mut content = String::new();
        for i in 0..5000 {
            content.push_str(&format!(
                "Paragraph number {i} with enough words to exceed the minimum block length for a paragraph in the vault.\n\n"
            ));
        }
        let blocks = split_into_blocks(&content);
        assert!(
            blocks.len() <= MAX_BLOCKS_PER_NOTE,
            "expected cap {} got {}",
            MAX_BLOCKS_PER_NOTE,
            blocks.len()
        );
    }

    #[test]
    fn split_into_blocks_merges_tiny_fragments() {
        let content = "A tiny fragment\n\nAnother small line\n\nA normal sized paragraph that has more than the minimum number of characters in it so it should remain its own block.\n";
        let blocks = split_into_blocks(content);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].1.contains("A tiny fragment\nAnother small line"));
        assert!(blocks[0].1.contains("A normal sized paragraph"));
    }

    #[test]
    fn split_into_sections_tracks_heading_breadcrumb() {
        let content = "# Transport\n\nIntro paragraph with enough length to stand on its own in the document.\n\n## Osmosis\n\nOsmosis moves water across a selectively permeable membrane.\n\n## Diffusion\n\nDiffusion spreads particles down their concentration gradient.\n";
        let chunks = split_into_sections(content, "Transport");
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].heading_path, vec!["Transport".to_string()]);
        assert_eq!(
            chunks[1].heading_path,
            vec!["Transport".to_string(), "Osmosis".to_string()]
        );
        assert_eq!(
            chunks[2].heading_path,
            vec!["Transport".to_string(), "Diffusion".to_string()]
        );
        assert!(chunks[1].text.contains("Osmosis moves water"));
        let embedding_input = gemma::document_input(
            "Transport",
            &chunks[1].heading_path,
            &chunks[1].text,
        );
        // The H1 equal to the note title is deduplicated from the breadcrumb.
        assert!(embedding_input.starts_with("title: Transport > Osmosis | text: "));
    }

    #[test]
    fn split_into_sections_keeps_code_blocks_and_tables_intact() {
        let content = "Intro paragraph with enough characters to remain a standalone block.\n\n```rust\nfn main() {\n\n    println!(\"hi\");\n}\n```\n\n| Name | Value |\n| --- | --- |\n| alpha | beta |\n\nClosing paragraph with enough characters to remain a standalone block.\n";
        let chunks = split_into_sections(content, "Note");
        let code = chunks
            .iter()
            .find(|chunk| chunk.text.contains("fn main()"))
            .expect("code chunk");
        assert!(code.text.starts_with("```rust"));
        assert!(code.text.ends_with("```"));
        assert!(code.text.contains("\n\n"));
        let table = chunks
            .iter()
            .find(|chunk| chunk.text.contains("| Name | Value |"))
            .expect("table chunk");
        assert!(table.text.contains("| --- | --- |"));
        assert!(table.text.contains("| alpha | beta |"));
    }

    #[test]
    fn split_oversized_paragraphs_with_bounded_overlap() {
        let long: String = (0..60)
            .map(|index| {
                format!(
                    "Osmosis sentence {index} moves water across a selectively permeable membrane in living cells. "
                )
            })
            .collect();
        let chunks = split_oversized_text(&long, OVERSIZED_BLOCK_CHARS, OVERSIZED_BLOCK_OVERLAP);
        assert!(chunks.len() > 1);
        for chunk in &chunks {
            assert!(
                chunk.chars().count() <= OVERSIZED_BLOCK_CHARS,
                "chunk exceeds limit: {}",
                chunk.chars().count()
            );
        }
        // Slight overlap: the next chunk shares a trailing/leading region with
        // the previous chunk rather than restarting at a hard discontinuity.
        fn overlap_chars(a: &str, b: &str) -> usize {
            let a: Vec<char> = a.chars().collect();
            let b: Vec<char> = b.chars().collect();
            for len in (1..=a.len().min(b.len())).rev() {
                if a[a.len() - len..] == b[..len] {
                    return len;
                }
            }
            0
        }
        let overlap = overlap_chars(&chunks[0], &chunks[1]);
        assert!(overlap > 0, "expected overlap between adjacent chunks");
        assert!(
            overlap <= OVERSIZED_BLOCK_OVERLAP + 4,
            "overlap should stay bounded, got {overlap}"
        );
    }

    #[test]
    fn oversized_paragraph_chunks_inherit_heading_path() {
        let payload = "Long paragraph sentence with meaning. ".repeat(120);
        let content = format!("## Details\n\n{payload}\n");
        let chunks = split_into_sections(&content, "Note");
        assert!(chunks.len() > 1);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.heading_path == vec!["Details".to_string()]));
    }

    #[test]
    fn block_index_finds_nearest_blocks() {
        let index = BlockIndex::build(vec![
            BlockPoint {
                note_id: "/v/a.md".into(),
                block_id: "a1".into(),
                vector: vec![1.0, 0.0, 0.0],
            },
            BlockPoint {
                note_id: "/v/b.md".into(),
                block_id: "b1".into(),
                vector: vec![0.0, 1.0, 0.0],
            },
            BlockPoint {
                note_id: "/v/c.md".into(),
                block_id: "c1".into(),
                vector: vec![0.8, 0.2, 0.0],
            },
        ]);
        let hits = index.search(&[1.0, 0.0, 0.0], 2, Some("/v/a.md"));
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, "/v/c.md");
        assert_eq!(hits[1].0, "/v/b.md");
        assert!(hits[0].2 > hits[1].2);
    }

    #[test]
    fn unknown_size_keeps_a_note_and_a_small_known_size_drops_it() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let vault = crate::knowledge::vault(&db.conn, dir.path()).unwrap();
        for (path, size) in [("/v/unknown.md", None), ("/v/small.md", Some(3i64)), ("/v/big.md", Some(900))] {
            db.conn
                .execute(
                    "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,size_bytes)
                     VALUES (?1,?2,?1,?1,'h',?3)",
                    params![path, vault, size],
                )
                .unwrap();
        }
        assert!(!is_empty_note(&db.conn, "/v/unknown.md"));
        assert!(is_empty_note(&db.conn, "/v/small.md"));
        assert!(!is_empty_note(&db.conn, "/v/big.md"));
        assert!(!is_empty_note(&db.conn, "/v/not-indexed.md"));
    }

    #[test]
    fn int8_block_text_and_representatives_come_from_the_note_file() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.md");
        let content = "# Topic\n\nOsmosis moves water across a selectively permeable membrane.\n";
        std::fs::write(&file, content).unwrap();
        let path = file.to_string_lossy().into_owned();
        let scope = Scope { root: String::new(), model: None, dims: 4 };
        let vectors = VectorIndex::in_memory(&db.conn, scope).unwrap();
        let chunks = split_into_sections(content, "note");
        let id = chunks[0].id.clone();
        vectors::write_blocks(&db.conn, &path, &[(id.clone(), vec![1.0, 0.0, 0.0, 0.0])], "h", "m")
            .unwrap();
        let texts = block_texts(&db.conn, &[(path.clone(), id.clone())]).unwrap();
        assert_eq!(texts[&(path.clone(), id.clone())], chunks[0].text);
        // A block that moved keeps its input hash and is still found.
        let moved = format!("{}-7", input_key(&id).unwrap());
        let texts = block_texts(&db.conn, &[(path.clone(), moved.clone())]).unwrap();
        assert_eq!(texts[&(path.clone(), moved)], chunks[0].text);
        let chosen = representative_blocks(&db.conn, &vectors, &path, 4).unwrap();
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].1, chunks[0].text);
        assert_eq!(input_key("my-anchor"), None);
    }

    #[test]
    fn rerank_helpers_use_indexes() {
        let db = crate::db::Database::open(":memory:").unwrap();
        for sql in [TARGET_NOTES_SQL, TAG_NEIGHBOURS_SQL] {
            let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            let lines: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(nulls), |r| r.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(lines.iter().all(|l| !l.starts_with("SCAN")), "{lines:?}");
        }
    }

    #[test]
    fn title_tag_boost_is_bounded() {
        let query_tags = HashSet::from(["biology".to_string(), "physics".to_string()]);
        let candidate_tags = HashSet::from(["physics".to_string()]);
        let boost = title_tag_boost("Quantum Physics", &query_tags, "Physics Notes", &candidate_tags);
        assert!(boost > 0.0 && boost <= 0.08);
        assert_eq!(
            title_tag_boost("", &HashSet::new(), "Other", &HashSet::new()),
            0.0
        );
    }

    #[test]
    fn model_signature_is_versioned_embeddinggemma() {
        assert_eq!(gemma::MODEL_SIGNATURE, "embeddinggemma-300m:v3-chunk-avg");
        assert_eq!(MIN_SIMILARITY_SCORE, 0.48);
    }

    #[test]
    fn stale_bge_rows_are_purged_without_touching_notes() {
        let db = crate::db::Database::open(":memory:").unwrap();
        db.conn
            .execute(
                "INSERT INTO notes (id,title,path,updated_at) VALUES ('/vault/a.md','A','/vault/a.md',0)",
                [],
            )
            .unwrap();
        let vector = vec![0.1f32; gemma::DIMENSIONS];
        save_note_embedding(&db.conn, "/vault/a.md", &vector).unwrap();
        save_block_embedding(&db.conn, "/vault/a.md", "b1", "text", &vector).unwrap();
        db.conn
            .execute(
                "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES ('/vault/a.md','note','h','Qdrant/bge-base-en-v1.5-onnx-Q:768:max512:v1')",
                [],
            )
            .unwrap();
        let purged = purge_stale_embeddings(&db.conn, gemma::MODEL_SIGNATURE).unwrap();
        assert!(purged >= 2);
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM embeddings", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM block_embeddings", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        // New-signature rows are retained across reloads.
        save_note_embedding(&db.conn, "/vault/a.md", &vector).unwrap();
        provenance(
            &db.conn,
            "/vault/a.md",
            "note",
            "content",
            gemma::MODEL_SIGNATURE,
        )
        .unwrap();
        assert_eq!(
            purge_stale_embeddings(&db.conn, gemma::MODEL_SIGNATURE).unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM embeddings", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn a_model_change_purges_int8_rows_too() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let conn = &db.conn;
        vectors::ensure_columns(conn).unwrap();
        for (path, model) in [("/v/stale.md", "old:v1"), ("/v/current.md", gemma::MODEL_SIGNATURE)] {
            vectors::write_blocks(conn, path, &[("b".into(), vec![1.0, 0.0])], "h", model).unwrap();
        }
        assert_eq!(purge_stale_embeddings(conn, gemma::MODEL_SIGNATURE).unwrap(), 2);
        let left: Vec<String> = conn
            .prepare(
                "SELECT note_id FROM block_vectors_i8
                 UNION ALL SELECT path FROM knowledge_embedding_provenance",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(left, ["/v/current.md", "/v/current.md"]);
    }

    #[test]
    fn purging_in_small_batches_removes_every_stale_row() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let conn = &db.conn;
        vectors::ensure_columns(conn).unwrap();
        for i in 0..23 {
            let model = if i % 3 == 0 { gemma::MODEL_SIGNATURE } else { "old:v1" };
            let path = format!("/v/{i}.md");
            vectors::write_blocks(conn, &path, &[("b".into(), vec![1.0, 0.0])], "h", model).unwrap();
        }
        assert_eq!(purge_stale_in_batches(conn, gemma::MODEL_SIGNATURE, 4).unwrap(), 30);
        let left: i64 = conn
            .query_row("SELECT count(*) FROM block_vectors_i8", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 8);
    }

    #[test]
    fn embedding_model_status_serializes_contract_fields() {
        let status = EmbeddingModelStatus {
            state: "ready".into(),
            model: gemma::MODEL_ID.into(),
            source: Some("bundled"),
            dimensions: gemma::DIMENSIONS as u32,
            context_tokens: gemma::CONTEXT_TOKENS,
            indexed_notes: 3,
            indexed_blocks: 12,
            message: "Embedding model is ready.".into(),
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["model"], "embeddinggemma-300m");
        assert_eq!(value["source"], "bundled");
        assert_eq!(value["dimensions"], 768);
        assert_eq!(value["contextTokens"], 2_048);
        assert_eq!(value["indexedNotes"], 3);
        assert_eq!(value["indexedBlocks"], 12);
    }

    #[test]
    fn is_short_note_flags_ultra_short_notes() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let dir = std::env::temp_dir().join(format!("prism-test-short-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let short_path = dir.join("short.md");
        let long_path = dir.join("long.md");
        std::fs::write(&short_path, "Hello world").unwrap();
        std::fs::write(
            &long_path,
            "A note with substantially more than fifty characters of real text content inside it.",
        )
        .unwrap();

        db.conn
            .execute(
                "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params!["short", "Short", short_path.to_string_lossy(), 12345678i64],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params!["long", "Long", long_path.to_string_lossy(), 12345678i64],
            )
            .unwrap();

        assert!(is_short_note(&db.conn, "short"));
        assert!(!is_short_note(&db.conn, "long"));
        assert!(is_short_note(&db.conn, "missing"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn bach_wiki_note() -> String {
        [
            "---",
            "title: Johann Sebastian Bach",
            "tags: [music, baroque]",
            "---",
            "# Johann Sebastian Bach",
            "",
            "**Source URL:** https://en.wikipedia.org/wiki/Johann_Sebastian_Bach",
            "",
            "From Wikipedia, the free encyclopedia",
            "",
            "Jump to content",
            "",
            "Main menu",
            "",
            "Toggle the table of contents",
            "",
            "47 languages",
            "",
            "Johann Sebastian Bach was a German composer and musician of the late Baroque period. He is known for instrumental compositions such as the [Brandenburg Concertos](https://en.wikipedia.org/wiki/Brandenburg_Concertos) and vocal music such as the St Matthew Passion.[[1]](#cite_note-1) He worked as Thomaskantor in [Leipzig](https://en.wikipedia.org/wiki/Leipzig).[citation needed]",
            "",
            "## Life [edit]",
            "",
            "![Portrait of Bach](https://upload.wikimedia.org/bach.jpg)",
            "",
            "Bach was born in Eisenach into a musical family. He held positions as organist and court musician before moving to Leipzig in 1723. See https://example.org/bach for a timeline.",
            "",
            "## Works",
            "",
            "His church cantatas include [Unser Mund sei voll Lachens, BWV 110](https://en.wikipedia.org/wiki/Unser_Mund_sei_voll_Lachens,_BWV_110), written for Christmas Day. He also composed the Mass in B minor and many chorales.[23] A later scholar, [Georg Christian Lehms](https://en.wikipedia.org/wiki/Georg_Christian_Lehms), wrote the libretto for some cantatas.",
            "",
            "<div class=\"navbox\">",
            "| v · t · e Baroque music |",
            "| --- |",
            "| Composers | Bach |",
            "</div>",
            "",
            "## References",
            "",
            "1. Boyd, Malcolm (2000). Bach: The Brandenburg Concertos. Cambridge University Press. ISBN 978-0-521-62428-2.",
            "2. https://en.wikipedia.org/wiki/Johann_Sebastian_Bach",
            "",
            "## External links",
            "",
            "* [Bach Digital](https://www.bach-digital.de)",
            "* https://example.org/bach",
            "",
            "## Categories",
            "",
            "Spring in Leipzig",
        ]
        .join("\n")
    }

    fn lehms_wiki_note() -> String {
        [
            "# Georg Christian Lehms",
            "",
            "**Source URL:** https://en.wikipedia.org/wiki/Georg_Christian_Lehms",
            "",
            "From Wikipedia, the free encyclopedia",
            "",
            "47 languages",
            "",
            "Georg Christian Lehms was a German poet and librettist. He wrote cantata texts for [Johann Sebastian Bach](https://en.wikipedia.org/wiki/Johann_Sebastian_Bach), including Unser Mund sei voll Lachens, BWV 110, first performed in Leipzig in 1725.[1]",
            "",
            "[edit]",
            "",
            "## Life",
            "",
            "Lehms studied in Leipzig and worked as a court poet. He also wrote occasional poetry for Dresden.[2]",
            "",
            "## Works",
            "",
            "His libretti were set by several composers of the Baroque era. https://example.org/lehmsworks",
            "",
            "## References",
            "",
            "1. Literarischer Verein (1855). Lehms, Georg Christian. Leipzig.",
            "",
            "## External links",
            "",
            "* [Lehms bibliography](https://example.org/lehms)",
        ]
        .join("\n")
    }

    fn bwv110_wiki_note() -> String {
        [
            "# Unser Mund sei voll Lachens, BWV 110",
            "",
            "**Source URL:** https://en.wikipedia.org/wiki/Unser_Mund_sei_voll_Lachens,_BWV_110",
            "",
            "From Wikipedia, the free encyclopedia",
            "",
            "Jump to content",
            "",
            "## Background",
            "",
            "Unser Mund sei voll Lachens (Let your mouth be full of laughter), BWV 110, is a church cantata by [Johann Sebastian Bach](https://en.wikipedia.org/wiki/Johann_Sebastian_Bach). Bach composed it in Leipzig for Christmas Day and first performed it on 25 December 1725.[1]",
            "",
            "## Music",
            "",
            "The cantata in seven movements is scored for four vocal soloists, a four-part choir, and a Baroque instrumental ensemble. The text was written by [Georg Christian Lehms](https://en.wikipedia.org/wiki/Georg_Christian_Lehms).[edit]",
            "",
            "## References",
            "",
            "1. Dürr, Alfred (2005). The Cantatas of J. S. Bach. Oxford University Press. ISBN 978-0-19-816707-5.",
            "",
            "## External links",
            "",
            "* [Bach cantatas website](https://www.bach-cantatas.com/BWV110.htm)",
        ]
        .join("\n")
    }

    fn quantum_wiki_note() -> String {
        [
            "# Quantum mechanics",
            "",
            "**Source URL:** https://en.wikipedia.org/wiki/Quantum_mechanics",
            "",
            "From Wikipedia, the free encyclopedia",
            "",
            "Jump to content",
            "",
            "Main menu",
            "",
            "47 languages",
            "",
            "Quantum mechanics is a fundamental theory in physics that describes nature at the smallest scales of energy levels of atoms and subatomic particles.[1] It explains phenomena such as superposition, entanglement, and the uncertainty principle.",
            "",
            "[edit]",
            "",
            "## Overview",
            "",
            "In classical physics, measurements are continuous and deterministic. Quantum theory introduced quantized energy and wave-particle duality through experiments on black-body radiation and the photoelectric effect.",
            "",
            "## Mathematical formulation",
            "",
            "The theory is formulated using wave functions, operators, and the Schrödinger equation. Matrix mechanics and path integrals provide equivalent descriptions.",
            "",
            "## References",
            "",
            "1. Griffiths, David (2018). Introduction to Quantum Mechanics. Cambridge University Press.",
            "",
            "## External links",
            "",
            "* [Quantum mechanics overview](https://example.org/quantum)",
        ]
        .join("\n")
    }

    fn sourdough_wiki_note() -> String {
        [
            "# Sourdough",
            "",
            "**Source URL:** https://en.wikipedia.org/wiki/Sourdough",
            "",
            "From Wikipedia, the free encyclopedia",
            "",
            "47 languages",
            "",
            "Sourdough is a bread made by fermenting flour and water with wild yeast and lactic acid bacteria. The process produces a tangy flavor and an airy crumb.[1]",
            "",
            "[edit]",
            "",
            "## Preparation",
            "",
            "A starter culture is maintained by feeding it flour and water daily. The dough is shaped by hand and baked in a hot oven with steam for a crisp crust.",
            "",
            "## History",
            "",
            "Sourdough baking dates back thousands of years, long before commercial yeast was available. Bakers in ancient Egypt and Rome used similar fermentation methods.",
            "",
            "## References",
            "",
            "1. Gänzle, Michael (2014). Enzymatic and bacterial conversions during sourdough fermentation.",
            "",
            "## External links",
            "",
            "* [Sourdough guide](https://example.org/sourdough)",
        ]
        .join("\n")
    }

    fn wiki_regression_notes() -> Vec<(&'static str, String)> {
        vec![
            ("Johann Sebastian Bach", bach_wiki_note()),
            ("Georg Christian Lehms", lehms_wiki_note()),
            ("Unser Mund sei voll Lachens, BWV 110", bwv110_wiki_note()),
            ("Quantum mechanics", quantum_wiki_note()),
            ("Sourdough", sourdough_wiki_note()),
        ]
    }

    #[test]
    fn clean_markdown_strips_web_clipper_and_wikipedia_chrome() {
        let cleaned = clean_markdown_for_embedding(&bach_wiki_note());
        for forbidden in [
            "Jump to content",
            "Main menu",
            "Toggle the table of contents",
            "From Wikipedia, the free encyclopedia",
            "47 languages",
            "[edit]",
            "[citation needed]",
            "](https://",
            "http://",
            "https://",
            "![Portrait",
            "## References",
            "## External links",
            "## Categories",
            "v · t · e",
            "Source URL",
            "<div",
            "Boyd, Malcolm",
        ] {
            assert!(
                !cleaned.contains(forbidden),
                "expected chrome {forbidden:?} to be removed:\n{cleaned}"
            );
        }
        for required in [
            "Johann Sebastian Bach",
            "Georg Christian Lehms",
            "BWV 110",
            "Unser Mund sei voll Lachens",
            "Leipzig",
            "Brandenburg Concertos",
            "Mass in B minor",
            "Thomaskantor",
        ] {
            assert!(
                cleaned.contains(required),
                "expected anchor/prose {required:?} to survive:\n{cleaned}"
            );
        }
        // No markdown link/image syntax or citation markers remain.
        assert!(!cleaned.contains("]("));
        assert!(!cleaned.contains("[["));
        assert!(!cleaned.contains("[1]"));
        assert!(!cleaned.contains("[23]"));

        // Balanced parentheses inside Wikipedia link targets are handled.
        let paren_link = clean_markdown_for_embedding(
            "See [Bach (composer)](https://en.wikipedia.org/wiki/Johann_Sebastian_Bach_(composer)) today.",
        );
        assert_eq!(paren_link, "See Bach (composer) today.");

        // Unrelated noisy Wikipedia notes are cleaned the same way.
        let quantum = clean_markdown_for_embedding(&quantum_wiki_note());
        assert!(!quantum.contains("Jump to content"));
        assert!(!quantum.contains("## References"));
        assert!(quantum.contains("superposition"));
        assert!(quantum.contains("Schrödinger equation"));
    }

    #[test]
    fn clean_markdown_keeps_real_prose_notes_and_sources_sections() {
        let real = [
            "---",
            "title: Research notes",
            "---",
            "# Research notes",
            "",
            "Opening paragraph with enough real prose to stay.",
            "",
            "## Notes",
            "",
            "This paragraph is real prose that explains the author's own observations in detail, with more than twenty words so it is clearly not a citation list or link farm.",
            "",
            "## Sources",
            "",
            "* [Archived source](https://example.org/source)",
            "--- end of file ---",
            "<!-- LINKER_START -->",
            "Linked from somewhere",
            "<!-- LINKER_END -->",
        ]
        .join("\n");
        let cleaned = clean_markdown_for_embedding(&real);
        assert!(!cleaned.contains("title: Research notes"));
        assert!(!cleaned.contains("Linked from somewhere"));
        assert!(!cleaned.contains("LINKER_START"));
        assert!(!cleaned.contains("https://"));
        assert!(
            cleaned.contains("## Notes"),
            "real Notes prose must survive:\n{cleaned}"
        );
        assert!(cleaned.contains("author's own observations"));
        assert!(
            !cleaned.contains("## Sources"),
            "link-list Sources section should be dropped:\n{cleaned}"
        );
        assert!(!cleaned.contains("Archived source"));
    }

    #[test]
    fn chunks_never_emit_standalone_headings_and_carry_note_title() {
        for (title, raw) in wiki_regression_notes() {
            let chunks = split_into_sections(&raw, title);
            assert!(!chunks.is_empty(), "note {title} produced no chunks");
            for chunk in &chunks {
                assert!(
                    !chunk.text.trim().is_empty(),
                    "empty chunk in {title}"
                );
                let has_prose = chunk
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .any(|line| markdown_heading(line).is_none());
                assert!(
                    has_prose,
                    "standalone heading-only chunk in {title}: {:?}",
                    chunk.text
                );
                let embedding_input =
                    gemma::document_input(title, &chunk.heading_path, &chunk.text);
                assert!(
                    embedding_input.starts_with(&format!("title: {title}")),
                    "chunk missing note title anchor for {title}: {embedding_input}"
                );
                let label = embedding_input
                    .split(" | text: ")
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                assert!(
                    !label.contains(&format!("{title} > {title}").to_ascii_lowercase()),
                    "duplicate title in embedding input: {embedding_input}"
                );
                assert!(
                    !chunk.text.contains("https://") && !chunk.text.contains("Jump to content"),
                    "chrome leaked into chunk: {}",
                    chunk.text
                );
                assert!(
                    chunk.text.chars().count() <= OVERSIZED_BLOCK_CHARS + 400,
                    "chunk too large ({} chars) in {title}",
                    chunk.text.chars().count()
                );
            }
        }
    }

    #[test]
    fn giant_tables_split_with_repeated_header_without_standalone_headings() {
        let mut content = String::from("## Table\n\n| Name | Value |\n| --- | --- |\n");
        for index in 0..200 {
            content.push_str(&format!(
                "| row-{index:03} | some value text for row {index} with padding |\n"
            ));
        }
        let chunks = split_into_sections(&content, "Big");
        assert!(chunks.len() > 1, "giant table should split");
        for chunk in &chunks {
            assert!(chunk.text.contains("| Name | Value |"), "{}", chunk.text);
            assert!(chunk.text.contains("| --- | --- |"), "{}", chunk.text);
            assert!(chunk
                .text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .any(|line| markdown_heading(line).is_none()));
            assert!(chunk.text.chars().count() <= OVERSIZED_BLOCK_CHARS + 100);
        }
    }

    #[test]
    fn salient_terms_extract_names_and_catalog_ids() {
        let raw = bach_wiki_note();
        let cleaned = clean_markdown_for_embedding(&raw);
        let terms = extract_salient_terms("Johann Sebastian Bach", &cleaned);
        let lowered: Vec<String> = terms.iter().map(|term| term.to_lowercase()).collect();
        assert!(
            lowered.iter().any(|term| term == "johann sebastian bach"),
            "missing full name: {terms:?}"
        );
        assert!(
            lowered.iter().any(|term| term == "georg christian lehms"),
            "missing second name: {terms:?}"
        );
        assert!(
            lowered.iter().any(|term| term == "bwv 110"),
            "missing catalog id: {terms:?}"
        );

        let weighted = extract_salient_terms_weighted("Johann Sebastian Bach", &cleaned);
        let lehms_cleaned = clean_markdown_for_embedding(&lehms_wiki_note());
        let quantum_cleaned = clean_markdown_for_embedding(&quantum_wiki_note());
        let lehms_overlap = lexical_overlap_score(&weighted, &lehms_cleaned);
        let quantum_overlap = lexical_overlap_score(&weighted, &quantum_cleaned);
        assert!(
            lehms_overlap > 0.10,
            "expected lexical entity overlap with Lehms, got {lehms_overlap}"
        );
        assert!(
            quantum_overlap < 0.05,
            "unrelated quantum note must not overlap: {quantum_overlap}"
        );
    }

    #[test]
    fn chunk_pair_maxsim_top3_rrf_and_calibration() {
        let query = vec![vec![1.0f32, 0.0, 0.0]];
        let candidate = vec![
            vec![1.0f32, 0.0, 0.0],
            vec![0.8f32, 0.6, 0.0],
            vec![0.6f32, 0.8, 0.0],
        ];
        let score = chunk_pair_score(&query, &candidate);
        assert!((score.max_sim - 1.0).abs() < 1e-5);
        let expected_top3 = (1.0 + 0.8 + 0.6) / 3.0;
        assert!((score.top3_mean - expected_top3).abs() < 1e-4);
        assert!(
            (score.dense_score - (0.55 * 1.0 + 0.45 * expected_top3)).abs() < 1e-4
        );
        assert_eq!(score.best_candidate_index, Some(0));
        assert_eq!(score.best_query_index, Some(0));

        // Fewer than three available pairs average cleanly.
        let small = chunk_pair_score(&[vec![1.0f32, 0.0]], &[vec![0.6f32, 0.8]]);
        assert!((small.max_sim - 0.6).abs() < 1e-5);
        assert!((small.top3_mean - 0.6).abs() < 1e-5);
        assert!((small.dense_score - 0.6).abs() < 1e-5);

        // Exact RRF formula: w_dense/(60+rank) + w_bm25/(60+rank).
        let (rrf_both, norm_both) = rrf_score(Some(1), Some(1));
        let expected_rrf = 0.65 / 61.0 + 0.35 / 61.0;
        assert!((rrf_both - expected_rrf).abs() < 1e-6);
        assert!((norm_both - 1.0).abs() < 1e-6);
        let (rrf_dense, norm_dense) = rrf_score(Some(1), None);
        assert!((rrf_dense - 0.65 / 61.0).abs() < 1e-6);
        assert!((norm_dense - 0.65).abs() < 1e-5);
        let (rrf_bm25, _) = rrf_score(None, Some(1));
        assert!((rrf_bm25 - 0.35 / 61.0).abs() < 1e-6);

        // Strong pure-dense and strong exact-entity pairs both pass 0.48.
        assert!(calibrate_match_score(0.58, 0.0, 0.65) >= 0.48);
        assert!(calibrate_match_score(0.30, 0.0, 0.30) < 0.48);
        assert!(calibrate_match_score(0.20, 0.80, 0.50) >= 0.48);
        // Both strong signals are lifted above either signal alone.
        let both = calibrate_match_score(0.55, 0.60, 0.80);
        assert!(both > calibrate_match_score(0.55, 0.0, 0.80));
        assert!(both > calibrate_match_score(0.0, 0.60, 0.80));
    }

    fn topic_vector(topic: usize, chunk_index: usize) -> Vec<f32> {
        let mut vector = vec![0.0f32; 8];
        vector[topic] = 1.0;
        vector[4 + (chunk_index % 4)] = 0.03 * ((chunk_index % 3) + 1) as f32;
        vector
    }

    /// Mandatory regression: realistic noisy Wikipedia-clipped notes for
    /// Johann Sebastian Bach, Georg Christian Lehms, and BWV 110 plus two
    /// unrelated notes. Verifies cleaning, heading/title-anchored chunks, and
    /// that chunk-to-chunk MaxSim + BM25 RRF ranks the music trio strongly
    /// above the unrelated notes.
    #[test]
    fn bach_lehms_bwv110_rank_above_unrelated_wikipedia_notes_with_maxsim_and_bm25_rrf() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&db.conn, dir.path()).unwrap();
        let notes = wiki_regression_notes();
        let topics = [0usize, 0, 0, 1, 2];

        let mut paths: Vec<String> = Vec::new();
        let mut all_chunks: Vec<(String, String, Vec<f32>)> = Vec::new();
        let mut bach_query_chunks: Vec<QueryChunk> = Vec::new();
        let mut bach_path = String::new();
        let mut bach_cleaned = String::new();

        for ((title, raw), topic) in notes.iter().zip(topics) {
            let path = dir.path().join(format!("{title}.md"));
            std::fs::write(&path, raw).unwrap();
            let path_str = path.to_string_lossy().to_string();
            paths.push(path_str.clone());
            db.conn
                .execute(
                    "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, ?2, ?3, 0)",
                    params![path_str, title, path_str],
                )
                .unwrap();
            db.conn
                .execute(
                    "INSERT INTO knowledge_notes (id, vault_id, path, title, hash, deleted) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                    params![path_str, vault_id, path_str, title, "test-hash"],
                )
                .unwrap();
            let chunks = split_into_sections(raw, title);
            assert!(!chunks.is_empty());
            for (index, chunk) in chunks.iter().enumerate() {
                let vector = topic_vector(topic, index);
                db.conn
                    .execute(
                        "INSERT INTO knowledge_fts (block_id, note_id, title, text) VALUES (?1, ?2, ?3, ?4)",
                        params![chunk.id, path_str, title, chunk.text],
                    )
                    .unwrap();
                save_block_embedding(&db.conn, &path_str, &chunk.id, &chunk.text, &vector)
                    .unwrap();
                all_chunks.push((path_str.clone(), chunk.id.clone(), vector.clone()));
                if *title == "Johann Sebastian Bach" {
                    bach_query_chunks.push(QueryChunk {
                        block_id: Some(chunk.id.clone()),
                        text: chunk.text.clone(),
                        vector,
                    });
                }
            }
            if *title == "Johann Sebastian Bach" {
                bach_path = path_str.clone();
                bach_cleaned = clean_markdown_for_embedding(raw);
            }
        }

        // BM25 lexical candidates over salient terms include the music trio.
        let bach_terms = extract_salient_terms("Johann Sebastian Bach", &bach_cleaned);
        let bm25_paths = crate::knowledge::search::keyword_candidates(
            &db.conn,
            &vault_id,
            &bach_terms,
            &bach_path,
            20,
        )
        .unwrap();
        assert!(
            bm25_paths.iter().any(|path| path.contains("Georg Christian Lehms")),
            "BM25 should retrieve Lehms: {bm25_paths:?}"
        );
        assert!(
            bm25_paths.iter().any(|path| path.contains("BWV 110")),
            "BM25 should retrieve BWV 110: {bm25_paths:?}"
        );

        let block_points: Vec<BlockPoint> = all_chunks
            .iter()
            .map(|(note_id, block_id, vector)| BlockPoint {
                note_id: note_id.clone(),
                block_id: block_id.clone(),
                vector: vector.clone(),
            })
            .collect();
        let blocks = BlockIndex::build(block_points);
        let note_entries: Vec<(String, Vec<f32>)> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), topic_vector(topics[index], 0)))
            .collect();
        let index = EmbeddingIndex::from_embeddings(note_entries, MIN_SIMILARITY_SCORE);

        let matches = rank_related(
            &db.conn,
            &bach_path,
            "Johann Sebastian Bach",
            &bach_cleaned,
            &bach_query_chunks,
            &blocks,
            &index,
            5,
            MIN_SIMILARITY_SCORE,
            &HashSet::new(),
        )
        .unwrap();

        assert!(
            matches.len() >= 2,
            "expected Lehms and BWV 110 matches, got {matches:?}"
        );
        let top_two: HashSet<&str> = matches
            .iter()
            .take(2)
            .map(|m| m.note_id.as_str())
            .collect();
        assert!(
            top_two.iter().any(|path| path.contains("Georg Christian Lehms")),
            "Lehms must rank in top two: {:?}",
            matches
                .iter()
                .map(|m| (&m.note_id, m.score))
                .collect::<Vec<_>>()
        );
        assert!(
            top_two.iter().any(|path| path.contains("BWV 110")),
            "BWV 110 must rank in top two: {:?}",
            matches
                .iter()
                .map(|m| (&m.note_id, m.score))
                .collect::<Vec<_>>()
        );
        for m in matches.iter().take(2) {
            assert!(
                m.score >= MIN_SIMILARITY_SCORE,
                "music trio must pass calibrated threshold: {m:?}"
            );
            assert!(m.matched_block_id.is_some(), "missing matched block id");
            let text = m.matched_text.as_deref().unwrap_or_default();
            assert!(!text.trim().is_empty(), "missing explanation snippet");
            assert!(!text.contains("https://"), "snippet leaked URL: {text}");
        }
        assert!(
            !matches.iter().take(2).any(|m| m.note_id.contains("Quantum") || m.note_id.contains("Sourdough")),
            "unrelated notes must not outrank the trio: {:?}",
            matches
                .iter()
                .map(|m| (&m.note_id, m.score))
                .collect::<Vec<_>>()
        );
        // Unrelated notes either fall below the threshold or rank clearly lower.
        for m in matches.iter().skip(2) {
            assert!(
                m.note_id.contains("Quantum") || m.note_id.contains("Sourdough"),
                "unexpected extra match: {m:?}"
            );
            assert!(
                m.score + 0.10 < matches[0].score,
                "unrelated note scored too close: {m:?} vs {:?}",
                matches[0]
            );
        }
    }

    #[test]
    fn mean_pool_l2_normalized_handles_average_norm_and_invalid_inputs() {
        assert!(mean_pool_l2_normalized(&[]).is_none());
        assert!(mean_pool_l2_normalized(&[vec![], vec![]]).is_none());
        assert!(mean_pool_l2_normalized(&[vec![0.0, 0.0]]).is_none());
        assert!(mean_pool_l2_normalized(&[vec![1.0, 0.0], vec![0.0, 0.0]]).is_some());

        let pooled = mean_pool_l2_normalized(&[
            vec![1.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0],
            vec![0.0, 1.0, 0.0],
        ])
        .unwrap();
        assert!((pooled.iter().map(|v| v * v).sum::<f32>().sqrt() - 1.0).abs() < 1e-5);
        let expected_x = 1.0 / 3.0f32;
        let expected_y = 2.0 / 3.0f32;
        let norm = (expected_x * expected_x + expected_y * expected_y).sqrt();
        assert!((pooled[0] - expected_x / norm).abs() < 1e-5);
        assert!((pooled[1] - expected_y / norm).abs() < 1e-5);
        assert!(pooled[2].abs() < 1e-6);

        // Mismatched dimensions and empty vectors are ignored; only matching
        // non-empty vectors contribute to the mean.
        let filtered = mean_pool_l2_normalized(&[
            vec![1.0, 1.0],
            vec![],
            vec![1.0, 0.0, 0.0],
            vec![1.0, 1.0],
        ])
        .unwrap();
        assert!((filtered[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
        assert!((filtered[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    }

    #[test]
    fn select_evenly_spans_start_middle_and_end_for_ultra_large_notes() {
        let items: Vec<usize> = (0..1_000).collect();
        let sampled = select_evenly(&items, 5);
        assert_eq!(sampled.len(), 5);
        assert_eq!(sampled[0], 0);
        assert_eq!(sampled[2], 499);
        assert_eq!(*sampled.last().unwrap(), 999);
        assert_eq!(select_evenly(&items, 0).len(), 0);
        assert_eq!(select_evenly(&items, 1), vec![0]);
        assert_eq!(select_evenly(&[1, 2, 3], 10), vec![1, 2, 3]);
    }

    #[test]
    fn large_note_chunk_and_average_keeps_late_topic_influence() {
        let mut content = String::from("# Big Note\n\n## Long Body\n\n");
        let repeated = "Photosynthesis converts light energy into chemical energy inside chloroplasts. "
            .repeat(13);
        let body = (0..26)
            .map(|_| repeated.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        content.push_str(&body);
        content.push_str(
            "\n\n## Sourdough Starter\n\nSourdough fermentation uses wild yeast and lactic acid bacteria to leaven flour and water.\n",
        );
        assert!(
            content.chars().count() > 25_000,
            "fixture must exceed 25,000 chars, got {}",
            content.chars().count()
        );

        let inputs = note_embedding_inputs(&content, "Big Note");
        assert!(inputs.len() > 10, "expected many chunks, got {}", inputs.len());
        assert!(
            inputs.iter().filter(|input| input.contains("Photosynthesis")).count() > 1
        );
        assert!(
            inputs.iter().any(|input| input.contains("Sourdough")),
            "late-note topic was truncated out of whole-note embedding inputs"
        );

        // Deterministic stand-in for EmbeddingGemma: front chunks map to axis
        // 0, the late sourdough chunk maps to axis 1.
        let vectors: Vec<Vec<f32>> = inputs
            .iter()
            .map(|input| {
                if input.contains("Sourdough") {
                    vec![0.0, 1.0]
                } else {
                    vec![1.0, 0.0]
                }
            })
            .collect();
        let pooled = mean_pool_l2_normalized(&vectors).unwrap();
        let front_only = mean_pool_l2_normalized(&[vec![1.0, 0.0]]).unwrap();
        assert!(
            pooled[1] > 0.02,
            "late topic must carry real weight in the averaged vector: {pooled:?}"
        );
        assert!(
            cosine_similarity(&pooled, &front_only) < 0.9995,
            "averaged vector must differ from front-only truncation"
        );
    }

    #[test]
    fn stored_block_embeddings_are_reused_for_whole_note_vector() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let note_id = "/vault/note.md";
        let content = "Fresh note content";
        db.conn
            .execute(
                "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, 'Note', ?1, 0)",
                params![note_id],
            )
            .unwrap();
        save_block_embedding(&db.conn, note_id, "b1", "one", &[3.0, 0.0, 0.0]).unwrap();
        save_block_embedding(&db.conn, note_id, "b2", "two", &[0.0, 4.0, 0.0]).unwrap();
        provenance(&db.conn, note_id, "block", content, gemma::MODEL_SIGNATURE).unwrap();

        let reused = note_vector_from_stored_blocks(
            &db.conn,
            note_id,
            content,
            gemma::MODEL_SIGNATURE,
        )
        .unwrap()
        .expect("current block embeddings should be reusable");
        assert!((reused[0] - 0.6).abs() < 1e-5);
        assert!((reused[1] - 0.8).abs() < 1e-5);
        assert!(reused[2].abs() < 1e-6);

        assert!(note_vector_from_stored_blocks(
            &db.conn,
            note_id,
            "Different content",
            gemma::MODEL_SIGNATURE
        )
        .unwrap()
        .is_none());
        assert!(note_vector_from_stored_blocks(
            &db.conn,
            note_id,
            content,
            "embeddinggemma-300m:v2-clean"
        )
        .unwrap()
        .is_none());
    }
}

#[cfg(test)]
mod renamed_note_tests {
    use super::unless_renamed;

    #[test]
    fn a_missing_note_row_is_not_an_error_but_other_failures_are() {
        let conn = crate::db::Database::open(":memory:").unwrap().conn;
        conn.execute_batch("INSERT INTO notes(id,path,title) VALUES('here','here','h')")
            .unwrap();
        let key = || Err("FOREIGN KEY constraint failed".to_string());
        assert_eq!(unless_renamed(&conn, "gone", key()), Ok(()));
        assert_eq!(unless_renamed(&conn, "here", key()), key());
        let other = || Err("model refused".to_string());
        assert_eq!(unless_renamed(&conn, "gone", other()), other());
    }
}

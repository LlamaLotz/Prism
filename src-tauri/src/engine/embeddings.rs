//! Local semantic embeddings + HNSW vector search.
//!
//! Uses the shared EmbeddingGemma 300M q8 ONNX embedder
//! (`crate::structure::gemma`) to produce 768-dimensional embeddings, and
//! `hnsw_rs` for logarithmic-time approximate nearest neighbour search at both
//! note and block granularity. The legacy `fastembed` BGE model is retained
//! only as an offline fallback for the structure layer when EmbeddingGemma
//! cannot be loaded.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use hnsw_rs::prelude::*;
use rusqlite::{params, Connection};

use crate::db::{
    clear_block_embeddings, clear_note_embedding, get_block_texts, load_all_block_embeddings,
    load_all_embeddings, load_block_embeddings_for_note, save_block_embedding,
    save_note_embedding, BlockEmbedding, SemanticMatch,
};
use crate::structure::gemma::{self, GemmaEmbedder};

/// Graph construction parameters (accuracy/speed trade-off).
const HNSW_MAX_CONNECTION: usize = 24;
const HNSW_EF_CONSTRUCTION: usize = 200;
const HNSW_EF_SEARCH: usize = 128;

/// Calibrated EmbeddingGemma minimum cosine similarity for a LinkHub match.
/// Runtime-configurable through `linking.similarityThreshold`.
pub const MIN_SIMILARITY_SCORE: f32 = 0.58;

/// Maximum representative query units (title/intro + heading-diverse blocks +
/// recently updated blocks) used to characterize a note for LinkHub.
const QUERY_UNIT_LIMIT: usize = 16;

/// Number of texts fed to the model per inference pass during backfill.
pub const BACKFILL_BATCH_SIZE: usize = 16;

/// Minimum characters for a block to stand on its own.
const MIN_BLOCK_CHARS: usize = 40;

/// Ultra-short notes rely strictly on exact Keyword/Title Aho-Corasick.
const MIN_SEMANTIC_NOTE_CHARS: usize = 50;

/// Maximum number of blocks kept per note.
pub const MAX_BLOCKS_PER_NOTE: usize = 400;

/// Texts fed to the model per inference pass for block embeddings.
const BLOCK_EMBED_BATCH: usize = 32;

/// Oversized paragraphs are chunked with a small overlap instead of skipped.
const OVERSIZED_BLOCK_CHARS: usize = 1_500;
const OVERSIZED_BLOCK_OVERLAP: usize = 150;

/// Retained for compatibility with the file-size gates: note-level embeddings
/// truncate to the model context, and blocks handle everything else.
pub const MAX_EMBED_CHARS: usize = 200_000;

/// Maximum characters of a note passed to the whole-note embedding. The
/// EmbeddingGemma context is 2048 tokens; anything beyond the opening section
/// is represented by block embeddings.
const NOTE_EMBED_TRUNCATE_CHARS: usize = 16_000;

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

fn next_pow2(n: usize) -> usize {
    let mut v = n.max(2);
    while v & (v - 1) != 0 {
        v &= v - 1;
    }
    v << 1
}

fn hnsw_capacity_for(count: usize) -> usize {
    if count == 0 {
        16
    } else {
        next_pow2(count).max(16)
    }
}

fn hnsw_max_layer(capacity: usize) -> usize {
    16.min((capacity as f32).ln().trunc() as usize).max(1)
}

fn build_hnsw(pairs: &[(&Vec<f32>, usize)]) -> Hnsw<'static, f32, DistCosine> {
    let capacity = hnsw_capacity_for(pairs.len());
    let hnsw = Hnsw::<f32, DistCosine>::new(
        HNSW_MAX_CONNECTION,
        capacity,
        hnsw_max_layer(capacity),
        HNSW_EF_CONSTRUCTION,
        DistCosine {},
    );
    // Small graphs are inserted sequentially for deterministic connectivity;
    // large vault indexes use the parallel builder.
    if pairs.len() <= 64 {
        for (vector, id) in pairs {
            hnsw.insert((vector.as_slice(), *id));
        }
    } else {
        hnsw.parallel_insert(pairs);
    }
    hnsw
}

/// In-memory note-level vector index.
struct EmbeddingIndex {
    hnsw: Hnsw<'static, f32, DistCosine>,
    points: Vec<Option<(String, Vec<f32>)>>,
    id_map: HashMap<String, usize>,
    stale_count: usize,
    min_similarity: f32,
}

impl EmbeddingIndex {
    fn from_embeddings(entries: Vec<(String, Vec<f32>)>, min_similarity: f32) -> Self {
        let pairs: Vec<(&Vec<f32>, usize)> = entries
            .iter()
            .enumerate()
            .map(|(id, (_, vec))| (vec, id))
            .collect();
        let hnsw = build_hnsw(&pairs);
        let mut id_map = HashMap::with_capacity(entries.len());
        let points = entries
            .into_iter()
            .enumerate()
            .map(|(id, (note_id, vec))| {
                id_map.insert(note_id.clone(), id);
                Some((note_id, vec))
            })
            .collect();
        EmbeddingIndex {
            hnsw,
            points,
            id_map,
            stale_count: 0,
            min_similarity,
        }
    }

    fn insert_new(&mut self, note_id: String, vector: Vec<f32>) {
        let id = self.points.len();
        self.hnsw.insert((vector.as_slice(), id));
        self.id_map.insert(note_id.clone(), id);
        self.points.push(Some((note_id, vector)));
    }

    fn rebuild(&mut self) {
        let live: Vec<(String, Vec<f32>)> = self.points.iter().flatten().cloned().collect();
        let pairs: Vec<(&Vec<f32>, usize)> = live
            .iter()
            .enumerate()
            .map(|(id, (_, vec))| (vec, id))
            .collect();
        self.hnsw = build_hnsw(&pairs);
        self.id_map.clear();
        self.points = live
            .into_iter()
            .enumerate()
            .map(|(id, (note_id, vec))| {
                self.id_map.insert(note_id.clone(), id);
                Some((note_id, vec))
            })
            .collect();
        self.stale_count = 0;
    }

    fn upsert(&mut self, note_id: &str, vector: Vec<f32>) {
        if let Some(&old_id) = self.id_map.get(note_id) {
            if let Some(slot) = self.points.get_mut(old_id) {
                *slot = None;
                self.stale_count += 1;
            }
            if self.stale_count > self.points.len() / 2 && self.stale_count > 32 {
                self.rebuild();
            }
        }
        self.insert_new(note_id.to_string(), vector);
    }

    fn remove(&mut self, note_id: &str) {
        if let Some(&old_id) = self.id_map.get(note_id) {
            if let Some(slot) = self.points.get_mut(old_id) {
                *slot = None;
                self.stale_count += 1;
            }
            self.id_map.remove(note_id);
            if self.stale_count > self.points.len() / 2 && self.stale_count > 32 {
                self.rebuild();
            }
        }
    }

    fn search(&self, query: &[f32], top_k: usize, exclude_note_id: &str) -> Vec<SemanticMatch> {
        let candidates = self
            .hnsw
            .search(query, top_k.max(8) * 4, HNSW_EF_SEARCH);
        let best =
            self.collect_matches(&candidates, exclude_note_id, Some(self.min_similarity));
        let mut matches: Vec<SemanticMatch> = best
            .into_iter()
            .map(|(note_id, score)| SemanticMatch {
                note_id,
                score,
                matched_text: None,
                matched_block_id: None,
            })
            .collect();
        matches.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.note_id.cmp(&b.note_id)));
        matches.truncate(top_k);
        matches
    }

    /// Candidate note scores without applying the LinkHub threshold yet.
    fn raw_search(
        &self,
        query: &[f32],
        candidate_k: usize,
        exclude_note_id: &str,
    ) -> Vec<(String, f32)> {
        let candidates = self
            .hnsw
            .search(query, candidate_k.max(8), HNSW_EF_SEARCH);
        let best = self.collect_matches(&candidates, exclude_note_id, None);
        let mut out: Vec<(String, f32)> = best.into_iter().collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    fn collect_matches(
        &self,
        candidates: &[Neighbour],
        exclude_note_id: &str,
        min_score: Option<f32>,
    ) -> HashMap<String, f32> {
        let mut best: HashMap<String, f32> = HashMap::with_capacity(candidates.len());
        for neighbour in candidates {
            let ext_id = neighbour.get_origin_id();
            let slot = match self.points.get(ext_id) {
                Some(Some(slot)) => slot,
                _ => continue,
            };
            if slot.0 == exclude_note_id {
                continue;
            }
            let score = (1.0 - neighbour.get_distance()).clamp(0.0, 1.0);
            if let Some(min) = min_score {
                if score < min {
                    continue;
                }
            }
            let entry = best.entry(slot.0.clone()).or_insert(0.0);
            if score > *entry {
                *entry = score;
            }
        }
        best
    }
}

#[derive(Clone, Debug)]
struct BlockPoint {
    note_id: String,
    block_id: String,
    vector: Vec<f32>,
}

/// In-memory HNSW index over block embeddings (paragraph/section chunks).
/// LinkHub queries this instead of scanning every block vector linearly.
struct BlockIndex {
    hnsw: Hnsw<'static, f32, DistCosine>,
    points: Vec<Option<BlockPoint>>,
    id_map: HashMap<(String, String), usize>,
    note_slots: HashMap<String, Vec<usize>>,
    stale_count: usize,
}

impl BlockIndex {
    fn build(points: Vec<BlockPoint>) -> Self {
        let pairs: Vec<(&Vec<f32>, usize)> = points
            .iter()
            .enumerate()
            .map(|(id, point)| (&point.vector, id))
            .collect();
        let hnsw = build_hnsw(&pairs);
        let mut id_map = HashMap::with_capacity(points.len());
        let mut note_slots: HashMap<String, Vec<usize>> = HashMap::new();
        let stored = points
            .into_iter()
            .enumerate()
            .map(|(id, point)| {
                id_map.insert((point.note_id.clone(), point.block_id.clone()), id);
                note_slots.entry(point.note_id.clone()).or_default().push(id);
                Some(point)
            })
            .collect();
        BlockIndex {
            hnsw,
            points: stored,
            id_map,
            note_slots,
            stale_count: 0,
        }
    }

    fn insert_point(&mut self, point: BlockPoint) {
        let id = self.points.len();
        self.hnsw.insert((point.vector.as_slice(), id));
        self.id_map
            .insert((point.note_id.clone(), point.block_id.clone()), id);
        self.note_slots
            .entry(point.note_id.clone())
            .or_default()
            .push(id);
        self.points.push(Some(point));
    }

    fn replace_note(&mut self, note_id: &str, points: Vec<BlockPoint>) {
        if let Some(slots) = self.note_slots.remove(note_id) {
            for id in slots {
                if let Some(slot) = self.points.get_mut(id).and_then(|slot| slot.take()) {
                    self.id_map.remove(&(slot.note_id, slot.block_id));
                    self.stale_count += 1;
                }
            }
        }
        for point in points {
            self.insert_point(point);
        }
        if self.stale_count > self.points.len().max(1) / 2 && self.stale_count > 32 {
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        let live: Vec<BlockPoint> = self.points.iter().filter_map(|point| point.clone()).collect();
        *self = Self::build(live);
    }

    /// HNSW search returning `(note_id, block_id, score)` for live points,
    /// sorted by descending cosine similarity, best per `(note, block)`.
    fn search(
        &self,
        query: &[f32],
        limit: usize,
        exclude_note_id: Option<&str>,
    ) -> Vec<(String, String, f32)> {
        if limit == 0 || self.points.is_empty() {
            return Vec::new();
        }
        let candidate_k = limit.saturating_mul(4).max(16);
        let candidates = self.hnsw.search(query, candidate_k, HNSW_EF_SEARCH);
        let mut best: HashMap<(String, String), f32> = HashMap::with_capacity(candidates.len());
        for neighbour in candidates {
            let ext_id = neighbour.get_origin_id();
            let Some(point) = self.points.get(ext_id).and_then(|point| point.as_ref()) else {
                continue;
            };
            if exclude_note_id.is_some_and(|excluded| excluded == point.note_id) {
                continue;
            }
            let score = (1.0 - neighbour.get_distance()).clamp(0.0, 1.0);
            let entry = best
                .entry((point.note_id.clone(), point.block_id.clone()))
                .or_insert(0.0);
            if score > *entry {
                *entry = score;
            }
        }
        let mut out: Vec<(String, String, f32)> = best
            .into_iter()
            .map(|((note_id, block_id), score)| (note_id, block_id, score))
            .collect();
        out.sort_by(|a, b| {
            b.2.total_cmp(&a.2)
                .then(a.0.cmp(&b.0))
                .then(a.1.cmp(&b.1))
        });
        out.truncate(limit);
        out
    }
}

/// On-disk path of a note (via the notes table), if resolvable.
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

fn note_byte_len(conn: &Connection, note_id: &str) -> Option<u64> {
    std::fs::metadata(&note_path(conn, note_id)?).ok().map(|m| m.len())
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

fn is_empty_note(conn: &Connection, note_id: &str) -> bool {
    matches!(note_byte_len(conn, note_id), Some(len) if len < MIN_BLOCK_CHARS as u64)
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
        .prepare("SELECT id FROM notes WHERE lower(title) = lower(?1) OR id = ?1")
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

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        text.chars().take(limit).collect()
    }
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

/// The semantic engine: shared EmbeddingGemma model + mutable HNSW indexes.
pub struct EmbeddingEngine {
    inference: Mutex<()>,
    foreground_waiters: std::sync::atomic::AtomicUsize,
    last_used: Mutex<std::time::Instant>,
    embedder: Arc<GemmaEmbedder>,
    model_signature: String,
    index: Mutex<EmbeddingIndex>,
    blocks: Mutex<BlockIndex>,
    min_similarity: Mutex<f32>,
    backfill_batch_size: Mutex<usize>,
    last_embedded_hash: Mutex<HashMap<String, u64>>,
}

impl EmbeddingEngine {
    /// Uses the already-loaded shared EmbeddingGemma embedder and rebuilds the
    /// HNSW indexes from SQLite. Stale vectors from other model signatures are
    /// purged here; notes are never modified, and backfill re-embeds them in
    /// the background.
    pub fn new(
        conn: &Connection,
        embedder: Arc<GemmaEmbedder>,
        config: &crate::config::RuntimeConfig,
    ) -> Result<Self, String> {
        let model_signature = gemma::MODEL_SIGNATURE.to_string();
        let stale = purge_stale_embeddings(conn, &model_signature)?;
        if stale > 0 {
            println!(
                "[embeddings] purged {stale} embedding row(s) from a previous model; background re-index will refresh them"
            );
        }

        // Drop stored embeddings for empty/near-empty notes and mismatched
        // vectors. Stale-provenance rows were already removed above.
        let stored = load_all_embeddings(conn)?;
        let entries = stored
            .into_iter()
            .filter(|(note_id, vector)| {
                if is_empty_note(conn, note_id) {
                    let _ = clear_note_embedding(conn, note_id);
                    false
                } else {
                    vector.len() == gemma::DIMENSIONS
                        && known_model(conn, note_id, "note", &model_signature)
                        && (config.vault_path.is_empty()
                            || Path::new(note_id).starts_with(&config.vault_path))
                }
            })
            .collect();
        let min_similarity = config.linking.similarity_threshold.clamp(0.0, 1.0);
        let index = EmbeddingIndex::from_embeddings(entries, min_similarity);

        let block_points: Vec<BlockPoint> = load_all_block_embeddings(conn)?
            .into_iter()
            .filter(|(note_id, _, _, vector)| {
                vector.len() == gemma::DIMENSIONS
                    && !is_empty_note(conn, note_id)
                    && known_model(conn, note_id, "block", &model_signature)
                    && (config.vault_path.is_empty()
                        || Path::new(note_id).starts_with(&config.vault_path))
            })
            .map(|(note_id, block_id, _text, vector)| BlockPoint {
                note_id,
                block_id,
                vector,
            })
            .collect();
        let blocks = BlockIndex::build(block_points);

        Ok(EmbeddingEngine {
            inference: Mutex::new(()),
            foreground_waiters: std::sync::atomic::AtomicUsize::new(0),
            last_used: Mutex::new(std::time::Instant::now()),
            embedder,
            model_signature,
            index: Mutex::new(index),
            blocks: Mutex::new(blocks),
            min_similarity: Mutex::new(min_similarity),
            backfill_batch_size: Mutex::new(config.linking.embedding_batch_size.max(1)),
            last_embedded_hash: Mutex::new(HashMap::new()),
        })
    }

    pub fn idle_for(&self) -> std::time::Duration {
        self.last_used.lock().unwrap().elapsed()
    }

    fn embed_inputs_serial(&self, inputs: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        let mut out = Vec::with_capacity(inputs.len());
        for chunk in inputs.chunks(BLOCK_EMBED_BATCH) {
            crate::knowledge::jobs::checkpoint()?;
            self.yield_to_foreground()?;
            let _lease = self
                .inference
                .lock()
                .map_err(|_| "Embedding inference lock is unavailable".to_string())?;
            *self.last_used.lock().unwrap() = std::time::Instant::now();
            out.extend(self.embedder.embed_prefixed(chunk)?);
        }
        Ok(out)
    }

    fn embed_single(&self, prefixed: String) -> Result<Vec<f32>, String> {
        self.embed_inputs_serial(vec![prefixed])?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    fn embed_document(&self, title: &str, text: &str) -> Result<Vec<f32>, String> {
        self.embed_single(gemma::document_input(title, &[], text))
    }

    fn search_query_vector(&self, text: &str) -> Result<Vec<f32>, String> {
        crate::knowledge::jobs::checkpoint()?;
        self.yield_to_foreground()?;
        let _lease = self
            .inference
            .lock()
            .map_err(|_| "Embedding inference lock is unavailable".to_string())?;
        *self.last_used.lock().unwrap() = std::time::Instant::now();
        self.embedder
            .embed_search_queries(std::slice::from_ref(&text.to_string()))?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    fn similarity_query_vector(&self, text: &str) -> Result<Vec<f32>, String> {
        crate::knowledge::jobs::checkpoint()?;
        self.yield_to_foreground()?;
        let _lease = self
            .inference
            .lock()
            .map_err(|_| "Embedding inference lock is unavailable".to_string())?;
        *self.last_used.lock().unwrap() = std::time::Instant::now();
        self.embedder
            .embed_similarity_queries(std::slice::from_ref(&text.to_string()))?
            .pop()
            .ok_or_else(|| "Embedding model returned no output.".to_string())
    }

    pub fn search_text(&self, text: &str, limit: usize) -> Result<Vec<SemanticMatch>, String> {
        if text.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let vector = self.search_query_vector(text)?;
        Ok(self
            .index
            .lock()
            .unwrap()
            .search(&vector, limit.min(1000), ""))
    }

    /// Semantic query -> indexed blocks via the block HNSW graph.
    pub fn search_blocks(
        &self,
        conn: &Connection,
        text: &str,
        limit: usize,
    ) -> Result<Vec<BlockEmbedding>, String> {
        if text.trim().is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let vector = self.search_query_vector(text)?;
        let hits = self
            .blocks
            .lock()
            .unwrap()
            .search(&vector, limit.min(1000), None);
        let pairs: Vec<(String, String)> = hits
            .iter()
            .map(|(note_id, block_id, _)| (note_id.clone(), block_id.clone()))
            .collect();
        let texts = get_block_texts(conn, &pairs)?;
        Ok(hits
            .into_iter()
            .map(|(note_id, block_id, score)| BlockEmbedding {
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

    fn yield_to_foreground(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        while self.foreground_waiters.load(Ordering::SeqCst) > 0 {
            crate::knowledge::jobs::checkpoint()?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Ok(())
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
        let mut index = self
            .index
            .lock()
            .map_err(|_| "Embedding index unavailable; restart Prism")?;
        *similarity = threshold;
        *batch_size = batch;
        index.min_similarity = threshold;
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

    pub fn generate_embedding(&self, text: &str) -> Result<Vec<f32>, String> {
        self.embed_document("", text)
    }

    /// Embeds `content` (whole-note document embedding) and persists it to
    /// SQLite + the in-memory note HNSW graph.
    pub fn generate_and_store(
        &self,
        conn: &Connection,
        note_id: &str,
        content: &str,
    ) -> Result<(), String> {
        if !is_embeddable_content(content) {
            crate::db::clear_note_embedding(conn, note_id)?;
            self.index.lock().unwrap().remove(note_id);
            self.last_embedded_hash.lock().unwrap().remove(note_id);
            println!("[embeddings] purged embedding for empty note: {note_id}");
            return Ok(());
        }

        let hash = fnv1a64(content.as_bytes());
        {
            let memo = self.last_embedded_hash.lock().unwrap();
            if memo.get(note_id) == Some(&hash)
                && input_matches(conn, note_id, "note", content, &self.model_signature)
            {
                return Ok(());
            }
        }

        let title = note_title(conn, note_id);
        let inference_text = truncate_chars(content, NOTE_EMBED_TRUNCATE_CHARS);
        let vector = self.embed_document(&title, &inference_text)?;
        crate::knowledge::jobs::checkpoint()?;
        ensure_current(note_id, content)?;
        save_note_embedding(conn, note_id, &vector)?;
        provenance(conn, note_id, "note", content, &self.model_signature)?;
        self.index.lock().unwrap().upsert(note_id, vector);
        self.last_embedded_hash
            .lock()
            .unwrap()
            .insert(note_id.to_string(), hash);
        Ok(())
    }

    fn note_query_units(&self, conn: &Connection, note_id: &str) -> Result<Vec<Vec<f32>>, String> {
        let whole = crate::db::get_note_embedding(conn, note_id)?
            .filter(|vector| vector.len() == gemma::DIMENSIONS);
        let block_limit = if whole.is_some() {
            QUERY_UNIT_LIMIT.saturating_sub(1)
        } else {
            QUERY_UNIT_LIMIT
        };
        let mut units = crate::db::get_note_block_vectors(conn, note_id, block_limit)?;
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
        {
            let blocks = self.blocks.lock().unwrap();
            let index = self.index.lock().unwrap();
            for unit in units {
                for (note_id, block_id, score) in blocks.search(unit, candidate_k, exclude_note_id)
                {
                    let entry = block_scores.entry((note_id, block_id)).or_insert(0.0);
                    if score > *entry {
                        *entry = score;
                    }
                }
                for (note_id, score) in index.raw_search(unit, candidate_k, exclude_note_id.unwrap_or("")) {
                    let entry = note_scores.entry(note_id).or_insert(0.0);
                    if score > *entry {
                        *entry = score;
                    }
                }
            }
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
            if !Path::new(&candidate_id).is_file() {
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
            let texts = get_block_texts(conn, &keys)?;
            for m in matches.iter_mut() {
                if let Some(block_id) = &m.matched_block_id {
                    m.matched_text = texts.get(&(m.note_id.clone(), block_id.clone())).cloned();
                }
            }
        }
        Ok(matches)
    }

    /// Finds the top-K conceptually related notes for `note_id` using the
    /// block-level HNSW index aggregated per target note plus the note HNSW
    /// index, with representative multi-section query units and title/tag
    /// boosts. Large notes are chunked, never rejected.
    pub fn find_related(
        &self,
        conn: &Connection,
        note_id: &str,
        top_k: usize,
    ) -> Result<Vec<SemanticMatch>, String> {
        if is_empty_note(conn, note_id) || is_short_note(conn, note_id) {
            return Ok(vec![]);
        }
        let units = self.note_query_units(conn, note_id)?;
        if units.is_empty() {
            return Err(format!("No embedding stored for note: {note_id}"));
        }
        let query_title = note_title(conn, note_id);
        let query_tags = tags_for_note(conn, note_id);
        self.aggregate_matches(
            conn,
            &units,
            top_k,
            Some(note_id),
            &query_title,
            &query_tags,
        )
    }

    /// Finds notes semantically related to free-text (query/topic/LINK_SUGGEST)
    /// using representative block+note HNSW aggregation. Uses the requested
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
    /// block embeddings + block HNSW points.
    pub fn generate_and_store_blocks(
        &self,
        conn: &Connection,
        note_id: &str,
        content: &str,
    ) -> Result<(), String> {
        let hash = fnv1a64(content.as_bytes());
        {
            let memo = self.last_embedded_hash.lock().unwrap();
            if memo.get(note_id) == Some(&hash)
                && input_matches(conn, note_id, "block", content, &self.model_signature)
            {
                return Ok(());
            }
        }

        let title = note_title(conn, note_id);
        let chunks = split_into_sections(content, &title);

        // Reuse vectors for blocks whose raw text/metadata (and therefore
        // block id, which hashes the document input) are unchanged.
        let existing: HashMap<(String, String), Vec<f32>> =
            if known_model(conn, note_id, "block", &self.model_signature) {
                load_block_embeddings_for_note(conn, note_id)?
            } else {
                vec![]
            }
            .into_iter()
            .map(|(block_id, text, vector)| ((block_id, text), vector))
            .collect();

        let mut reused: Vec<(BlockChunk, Vec<f32>)> = Vec::new();
        let mut to_embed: Vec<BlockChunk> = Vec::new();
        for chunk in chunks {
            match existing.get(&(chunk.id.clone(), chunk.text.clone())) {
                Some(vector) => reused.push((chunk, vector.clone())),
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

        crate::knowledge::jobs::checkpoint()?;
        ensure_current(note_id, content)?;
        {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM block_embeddings WHERE note_id = ?1",
                params![note_id],
            )
            .map_err(|e| e.to_string())?;
            for (chunk, vector) in &reused {
                save_block_embedding(&tx, note_id, &chunk.id, &chunk.text, vector)?;
            }
            for (chunk, vector) in to_embed.iter().zip(&new_vectors) {
                save_block_embedding(&tx, note_id, &chunk.id, &chunk.text, vector)?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        let mut points: Vec<BlockPoint> = Vec::with_capacity(reused.len() + to_embed.len());
        let mut chunk_pairs: Vec<(String, String)> = Vec::with_capacity(reused.len() + to_embed.len());
        for (chunk, vector) in &reused {
            points.push(BlockPoint {
                note_id: note_id.to_string(),
                block_id: chunk.id.clone(),
                vector: vector.clone(),
            });
            chunk_pairs.push((chunk.id.clone(), chunk.text.clone()));
        }
        for (chunk, vector) in to_embed.iter().zip(&new_vectors) {
            points.push(BlockPoint {
                note_id: note_id.to_string(),
                block_id: chunk.id.clone(),
                vector: vector.clone(),
            });
            chunk_pairs.push((chunk.id.clone(), chunk.text.clone()));
        }
        self.blocks.lock().unwrap().replace_note(note_id, points);

        provenance(conn, note_id, "block", content, &self.model_signature)?;
        map_chunks(conn, note_id, &chunk_pairs, &self.model_signature)?;
        self.last_embedded_hash
            .lock()
            .unwrap()
            .insert(note_id.to_string(), hash);
        Ok(())
    }

    /// Returns the top-K semantically matching blocks from other notes for
    /// `note_id`, using the block HNSW index and representative query units.
    pub fn find_block_matches(
        &self,
        conn: &Connection,
        note_id: &str,
        top_k: usize,
    ) -> Result<Vec<BlockEmbedding>, String> {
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
        let mut best: HashMap<(String, String), f32> = HashMap::new();
        {
            let blocks = self.blocks.lock().unwrap();
            for unit in &units {
                for (candidate_id, block_id, score) in
                    blocks.search(unit, candidate_k, Some(note_id))
                {
                    if score < min_sim || excluded.contains(&candidate_id) {
                        continue;
                    }
                    let entry = best.entry((candidate_id, block_id)).or_insert(0.0);
                    if score > *entry {
                        *entry = score;
                    }
                }
            }
        }
        let mut scored: Vec<((String, String), f32)> = best
            .into_iter()
            .filter(|((note_id, _), _)| {
                !is_empty_note(conn, note_id) && Path::new(note_id).is_file()
            })
            .collect();
        scored.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then(a.0 .0.cmp(&b.0 .0))
                .then(a.0 .1.cmp(&b.0 .1))
        });
        scored.truncate(top_k);

        let pairs: Vec<(String, String)> = scored
            .iter()
            .map(|((note_id, block_id), _)| (note_id.clone(), block_id.clone()))
            .collect();
        let texts = get_block_texts(conn, &pairs)?;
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

    /// Embeds whole notes for backfill in configurable batches.
    pub fn backfill(
        &self,
        conn: &Connection,
        pending: Vec<(String, String)>,
    ) -> Result<usize, String> {
        let mut count = 0usize;
        let batch_size = *self.backfill_batch_size.lock().unwrap();
        let eligible: Vec<&(String, String)> = pending
            .iter()
            .filter(|(_, content)| is_embeddable_content(content))
            .collect();
        for chunk in eligible.chunks(batch_size.max(1)) {
            let inputs: Vec<String> = chunk
                .iter()
                .map(|(id, content)| {
                    gemma::document_input(
                        &note_title(conn, id),
                        &[],
                        &truncate_chars(content, NOTE_EMBED_TRUNCATE_CHARS),
                    )
                })
                .collect();
            let embeddings = self.embed_inputs_serial(inputs)?;
            let mut index = self.index.lock().unwrap();
            let mut memo = self.last_embedded_hash.lock().unwrap();
            for ((id, content), vector) in chunk.iter().zip(embeddings) {
                save_note_embedding(conn, id, &vector)?;
                provenance(conn, id, "note", content, &self.model_signature)?;
                index.upsert(id, vector);
                memo.insert(id.clone(), fnv1a64(content.as_bytes()));
                count += 1;
            }
        }
        Ok(count)
    }

    /// Embeds blocks for every pending note (first-run/upgrade backfill).
    pub fn backfill_blocks(
        &self,
        conn: &Connection,
        pending: Vec<(String, String)>,
    ) -> Result<usize, String> {
        let mut count = 0usize;
        for (note_id, content) in &pending {
            let title = note_title(conn, note_id);
            let chunks = split_into_sections(content, &title);
            clear_block_embeddings(conn, note_id)?;
            if chunks.is_empty() {
                self.blocks.lock().unwrap().replace_note(note_id, Vec::new());
                self.last_embedded_hash.lock().unwrap().remove(note_id);
                continue;
            }
            let inputs: Vec<String> = chunks
                .iter()
                .map(|chunk| gemma::document_input(&title, &chunk.heading_path, &chunk.text))
                .collect();
            let vectors = self.embed_inputs_serial(inputs)?;
            let mut points = Vec::with_capacity(chunks.len());
            let mut pairs = Vec::with_capacity(chunks.len());
            {
                let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                for (chunk, vector) in chunks.iter().zip(vectors) {
                    save_block_embedding(&tx, note_id, &chunk.id, &chunk.text, &vector)?;
                    points.push(BlockPoint {
                        note_id: note_id.clone(),
                        block_id: chunk.id.clone(),
                        vector,
                    });
                    pairs.push((chunk.id.clone(), chunk.text.clone()));
                    count += 1;
                }
                tx.commit().map_err(|e| e.to_string())?;
            }
            self.blocks.lock().unwrap().replace_note(note_id, points);
            provenance(conn, note_id, "block", content, &self.model_signature)?;
            map_chunks(conn, note_id, &pairs, &self.model_signature)?;
            self.last_embedded_hash
                .lock()
                .unwrap()
                .insert(note_id.clone(), fnv1a64(content.as_bytes()));
        }
        Ok(count)
    }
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

/// FNV-1a 64-bit content hash for the last-embedded memo.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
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

fn flush_buffer(buffer: &mut String, out: &mut Vec<RawBlock>, heading_path: &[String]) {
    let text = buffer.trim();
    if !text.is_empty() {
        out.push(RawBlock {
            text: text.to_string(),
            heading_path: heading_path.to_vec(),
            atomic: false,
        });
    }
    buffer.clear();
}

fn heading_path_of(stack: &[(u8, String)]) -> Vec<String> {
    stack.iter().map(|(_, title)| title.clone()).collect()
}

fn collect_raw_blocks(body: &str) -> Vec<RawBlock> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out: Vec<RawBlock> = Vec::new();
    let mut stack: Vec<(u8, String)> = Vec::new();
    let mut buffer = String::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_buffer(&mut buffer, &mut out, &heading_path_of(&stack));
            i += 1;
            continue;
        }
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            flush_buffer(&mut buffer, &mut out, &heading_path_of(&stack));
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
            if !text.is_empty() {
                out.push(RawBlock {
                    text,
                    heading_path: heading_path_of(&stack),
                    atomic: true,
                });
            }
            continue;
        }
        if let Some((level, title)) = markdown_heading(line) {
            flush_buffer(&mut buffer, &mut out, &heading_path_of(&stack));
            stack.retain(|(existing_level, _)| *existing_level < level);
            stack.push((level, title));
            if !buffer.is_empty() {
                buffer.push('\n');
            }
            buffer.push_str(line.trim_end());
            i += 1;
            continue;
        }
        if table_start(&lines, i) {
            flush_buffer(&mut buffer, &mut out, &heading_path_of(&stack));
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
            if !text.is_empty() {
                out.push(RawBlock {
                    text,
                    heading_path: heading_path_of(&stack),
                    atomic: true,
                });
            }
            continue;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(line.trim_end());
        i += 1;
    }
    flush_buffer(&mut buffer, &mut out, &heading_path_of(&stack));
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

/// Heading-aware chunker. Fenced code blocks and Markdown tables stay intact,
/// oversized paragraphs are split with overlap, and every chunk carries its
/// active Markdown heading breadcrumb (H1 > H2 > H3 …).
pub fn split_into_sections(content: &str, title: &str) -> Vec<BlockChunk> {
    let body = strip_metadata(content);
    let mut chunks: Vec<RawBlock> = Vec::new();
    for raw in collect_raw_blocks(body) {
        if !raw.atomic && raw.text.chars().count() > OVERSIZED_BLOCK_CHARS {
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

    // Merge undersized non-atomic fragments into a neighbour so short lines
    // don't each become their own chunk. Code blocks and tables stay intact.
    let mut merged: Vec<RawBlock> = Vec::with_capacity(chunks.len());
    for block in chunks {
        let can_merge = merged.last().is_some_and(|previous| {
            !previous.atomic
                && !block.atomic
                && (previous.text.len() < MIN_BLOCK_CHARS || block.text.len() < MIN_BLOCK_CHARS)
                && previous.text.len() + block.text.len() + 1 <= 3 * MIN_BLOCK_CHARS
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

fn purge_stale_embeddings(conn: &Connection, signature: &str) -> Result<usize, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let mut removed = 0usize;
    removed += tx
        .execute(
            "DELETE FROM embeddings WHERE note_id NOT IN
             (SELECT path FROM knowledge_embedding_provenance WHERE kind='note' AND model=?1)",
            params![signature],
        )
        .map_err(|e| e.to_string())?;
    removed += tx
        .execute(
            "DELETE FROM block_embeddings WHERE note_id NOT IN
             (SELECT path FROM knowledge_embedding_provenance WHERE kind='block' AND model=?1)",
            params![signature],
        )
        .map_err(|e| e.to_string())?;
    let _ = tx.execute(
        "DELETE FROM knowledge_chunk_blocks WHERE model != ?1",
        params![signature],
    );
    removed += tx
        .execute(
            "DELETE FROM knowledge_embedding_provenance
             WHERE kind IN ('note','block') AND model != ?1",
            params![signature],
        )
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(removed)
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
    pub dimensions: u32,
    pub context_tokens: u32,
    pub indexed_notes: u64,
    pub indexed_blocks: u64,
    pub message: String,
}

/// Reports shared EmbeddingGemma status + stored index counts without loading
/// or downloading the model.
#[tauri::command]
pub fn get_embedding_model_status(
    app: tauri::AppHandle,
) -> Result<EmbeddingModelStatus, String> {
    let availability =
        gemma::availability(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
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
                    "SELECT count(*) FROM block_embeddings b
                     JOIN knowledge_notes n ON n.path=b.note_id
                     WHERE n.vault_id=?1 AND n.deleted=0",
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
        dimensions,
        context_tokens,
        indexed_notes,
        indexed_blocks,
        message,
    })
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
    }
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
mod tests {
    use super::*;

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
            embed_lock: std::sync::Arc::new(Mutex::new(())),
            linker_cache: Mutex::new(None),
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
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].1.contains("A tiny fragment\nAnother small line"));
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
        assert!(embedding_input.starts_with("title: Transport > Transport > Osmosis | text: "));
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
        assert_eq!(gemma::MODEL_SIGNATURE, "embeddinggemma-300m:v1");
        assert_eq!(MIN_SIMILARITY_SCORE, 0.58);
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
    fn embedding_model_status_serializes_contract_fields() {
        let status = EmbeddingModelStatus {
            state: "ready".into(),
            model: gemma::MODEL_ID.into(),
            dimensions: gemma::DIMENSIONS as u32,
            context_tokens: gemma::CONTEXT_TOKENS,
            indexed_notes: 3,
            indexed_blocks: 12,
            message: "Embedding model is ready.".into(),
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["model"], "embeddinggemma-300m");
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
}

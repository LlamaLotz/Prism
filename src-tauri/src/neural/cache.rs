//! SQLite cache, staleness checks, rename-invariant snapshot builder, and job registry.
//!
//! Strictly reads EmbeddingGemma vectors (`gemma::MODEL_SIGNATURE`) directly from SQLite.
//! Never loads the EmbeddingGemma ONNX session or BGE fallback.

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use super::binary::{
    fnv1a_32, folder_display_name, normalize_folder_rel, NeuralFolderEntry,
    NeuralProjectionHeader, NeuralProjectionPayload, FLAG_CACHED_READY, FLAG_COMPUTING,
    FLAG_GEMMA_AVAILABLE, FLAG_GEOMETRIC_FALLBACK, FLAG_STALE,
};
use super::umap::{
    slice_and_normalize_f32, slice_and_normalize_i8, DEFAULT_MATRYOSHKA_DIM,
};
use crate::path_util::strip_verbatim_str;
use crate::structure::gemma;

pub const WRITE_BATCH_ROWS: usize = 2_000;
const STALE_MIN_CHANGED: usize = 50;

#[derive(Debug, Clone)]
pub struct ProjectionMeta {
    pub model_signature: String,
    pub proj_version: u64,
    pub matryoshka_dim: u32,
    pub layout_kind: String,
    pub embedded_note_count: u32,
    pub embedded_block_count: u32,
    pub state_fingerprint: String,
    pub computed_at: i64,
}

#[derive(Debug, Clone)]
pub struct LoadedNoteVector {
    pub note_uid: String,
    pub source_hash: String,
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct NoteCoordRow {
    pub note_uid: String,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub source_hash: String,
}

#[derive(Debug, Clone)]
pub struct BlockCoordRow {
    pub block_uid: String,
    pub note_uid: String,
    pub dx: f32,
    pub dy: f32,
    pub dz: f32,
}

#[derive(Debug, Clone)]
pub struct CacheInspection {
    pub meta: Option<ProjectionMeta>,
    pub total_vault_notes: u32,
    pub embedded_note_count: u32,
    pub embedded_block_count: u32,
    pub gemma_available: bool,
    pub desired_dim: u32,
    pub stale: bool,
    pub state_fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct VaultSnapshot {
    pub projection_version: u64,
    pub note_uids: Vec<String>,
    pub block_slots: Vec<(String, u32)>,
    pub folders: Vec<NeuralFolderEntry>,
    /// Maps normalized absolute path and normalized vault-relative path to note index.
    pub note_path_to_idx: HashMap<String, u32>,
    pub includes_blocks: bool,
}

#[derive(Debug, Clone)]
pub struct JobStatus {
    pub running: bool,
    pub state: String,
    pub proj_version: u64,
    pub layout_kind: String,
    pub matryoshka_dim: u32,
    pub embedded_notes: u32,
    pub total_vault_notes: u32,
    pub progress: f32,
    pub message: Option<String>,
}

#[derive(Default)]
pub struct Registry {
    pub snapshots: HashMap<String, VaultSnapshot>,
    pub jobs: HashMap<String, JobStatus>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

pub fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

pub fn normalize_lookup_path(raw: &str) -> String {
    strip_verbatim_str(raw.trim())
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

fn note_rel_from_path(abs_path: &str, vault_root: &str) -> Option<String> {
    let norm_abs = normalize_lookup_path(abs_path);
    let norm_root = normalize_lookup_path(vault_root);
    if norm_root.is_empty() {
        return None;
    }
    let prefix = format!("{norm_root}/");
    norm_abs
        .strip_prefix(&prefix)
        .map(|s| s.to_string())
        .or_else(|| {
            // Case-insensitive drive prefix fallback on Windows.
            if norm_abs.len() > prefix.len()
                && norm_abs.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
            {
                Some(norm_abs[prefix.len()..].to_string())
            } else {
                None
            }
        })
}

fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1)"),
        [column],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

pub fn compute_state_fingerprint(
    model_signature: &str,
    matryoshka_dim: u32,
    embedded_notes: &[(String, String)],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(model_signature.as_bytes());
    hasher.update([0]);
    hasher.update(matryoshka_dim.to_le_bytes());
    hasher.update([0]);
    for (uid, hash) in embedded_notes {
        hasher.update(uid.as_bytes());
        hasher.update([b':']);
        hasher.update(hash.as_bytes());
        hasher.update([b'\n']);
    }
    format!("{:x}", hasher.finalize())
}

pub fn read_meta(conn: &Connection, vault_id: &str) -> Result<Option<ProjectionMeta>, String> {
    conn.query_row(
        "SELECT model_signature, proj_version, matryoshka_dim, layout_kind,
                embedded_note_count, embedded_block_count, state_fingerprint, computed_at
         FROM neural_projection_meta
         WHERE vault_id = ?1",
        [vault_id],
        |r| {
            Ok(ProjectionMeta {
                model_signature: r.get(0)?,
                proj_version: r.get::<_, i64>(1)?.max(0) as u64,
                matryoshka_dim: r.get::<_, i64>(2)?.max(0) as u32,
                layout_kind: r.get(3)?,
                embedded_note_count: r.get::<_, i64>(4)?.max(0) as u32,
                embedded_block_count: r.get::<_, i64>(5)?.max(0) as u32,
                state_fingerprint: r.get(6)?,
                computed_at: r.get(7)?,
            })
        },
    )
    .optional()
    .map_err(|e| format!("STORAGE_ERROR: {e}"))
}

fn count_embedded_blocks(conn: &Connection, vault_id: &str) -> Result<u32, String> {
    let has_source_hash = has_column(conn, "block_vectors_i8", "source_hash");
    let i8_hash_cond = if has_source_hash {
        "AND (b.source_hash IS NULL OR p.hash = b.source_hash)"
    } else {
        ""
    };
    let sig = gemma::MODEL_SIGNATURE;
    let i8_len = gemma::DIMENSIONS as i64;
    let f32_len = (gemma::DIMENSIONS * 4) as i64;

    let sql = format!(
        "SELECT COUNT(*) FROM (
            SELECT m.block_id
            FROM block_vectors_i8 b
            JOIN knowledge_notes n ON n.path = b.note_id AND n.vault_id = ?1 AND n.deleted = 0
            JOIN knowledge_chunk_blocks m ON m.note_id = n.id AND m.chunk_id = b.block_id AND m.model = ?2
            JOIN knowledge_blocks kb ON kb.id = m.block_id AND kb.deleted = 0
            JOIN knowledge_embedding_provenance p
              ON p.path = b.note_id AND p.kind = 'block_i8' AND p.model = ?2 {i8_hash_cond}
            WHERE length(b.vector) = ?3
            UNION
            SELECT m.block_id
            FROM block_embeddings b
            JOIN knowledge_notes n ON n.path = b.note_id AND n.vault_id = ?1 AND n.deleted = 0
            JOIN knowledge_chunk_blocks m ON m.note_id = n.id AND m.chunk_id = b.block_id AND m.model = ?2
            JOIN knowledge_blocks kb ON kb.id = m.block_id AND kb.deleted = 0
            JOIN knowledge_embedding_provenance p
              ON p.path = b.note_id AND p.kind = 'block' AND p.model = ?2
            WHERE length(b.vector) = ?4
        )"
    );
    let count: i64 = conn
        .query_row(&sql, params![vault_id, sig, i8_len, f32_len], |r| r.get(0))
        .unwrap_or(0);
    Ok(count.max(0) as u32)
}

/// Evaluates cache presence and staleness without loading any embedding BLOBs.
pub fn inspect_cache_state(
    conn: &Connection,
    vault_id: &str,
    override_dim: Option<u32>,
) -> Result<CacheInspection, String> {
    let total_vault_notes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM knowledge_notes WHERE vault_id = ?1 AND deleted = 0",
            [vault_id],
            |r| r.get(0),
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

    let sig = gemma::MODEL_SIGNATURE;
    let f32_len = (gemma::DIMENSIONS * 4) as i64;

    let mut embedded_notes: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT n.id, n.hash
                 FROM knowledge_notes n
                 JOIN embeddings e ON e.note_id = n.path
                 JOIN knowledge_embedding_provenance p
                   ON p.path = e.note_id AND p.kind = 'note' AND p.model = ?2
                 WHERE n.vault_id = ?1 AND n.deleted = 0 AND length(e.vector) = ?3
                 ORDER BY n.id",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let rows = stmt
            .query_map(params![vault_id, sig, f32_len], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        for row in rows {
            embedded_notes.push(row.map_err(|e| format!("STORAGE_ERROR: {e}"))?);
        }
    }

    let meta = read_meta(conn, vault_id)?;
    let desired_dim = override_dim
        .or_else(|| {
            meta.as_ref()
                .map(|m| m.matryoshka_dim)
                .filter(|&d| d == 128 || d == 256)
        })
        .unwrap_or(DEFAULT_MATRYOSHKA_DIM as u32);

    let embedded_note_count = embedded_notes.len() as u32;
    let gemma_available = embedded_note_count > 0;
    let embedded_block_count = if gemma_available {
        count_embedded_blocks(conn, vault_id)?
    } else {
        0
    };
    let state_fingerprint = compute_state_fingerprint(sig, desired_dim, &embedded_notes);

    let stale = if !gemma_available {
        false
    } else if let Some(ref m) = meta {
        if m.model_signature != sig || m.matryoshka_dim != desired_dim {
            true
        } else {
            let mut cached: HashMap<String, String> = HashMap::new();
            let mut stmt = conn
                .prepare_cached(
                    "SELECT note_uid, source_hash FROM neural_note_coords WHERE vault_id = ?1",
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let rows = stmt
                .query_map([vault_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            for row in rows {
                let (uid, h) = row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                cached.insert(uid, h);
            }

            let cached_count = cached.len();
            if cached_count == 0 {
                true
            } else {
                let mut changed = 0usize;
                for (uid, hash) in &embedded_notes {
                    match cached.remove(uid) {
                        Some(old_hash) if old_hash == *hash => {}
                        _ => changed += 1,
                    }
                }
                changed += cached.len(); // removed notes
                let threshold = STALE_MIN_CHANGED.max((cached_count + 9) / 10);
                changed >= threshold
            }
        }
    } else {
        true
    };

    Ok(CacheInspection {
        meta,
        total_vault_notes: total_vault_notes.max(0) as u32,
        embedded_note_count,
        embedded_block_count,
        gemma_available,
        desired_dim,
        stale,
        state_fingerprint,
    })
}

/// Loads ONLY current EmbeddingGemma note vectors sliced to `dim` bytes and L2-normalized.
pub fn load_gemma_note_vectors(
    conn: &Connection,
    vault_id: &str,
    dim: usize,
) -> Result<Vec<LoadedNoteVector>, String> {
    let sig = gemma::MODEL_SIGNATURE;
    let slice_bytes = (dim * 4) as i64;
    let full_bytes = (gemma::DIMENSIONS * 4) as i64;

    let mut stmt = conn
        .prepare_cached(
            "SELECT n.id, n.hash, substr(e.vector, 1, ?3)
             FROM knowledge_notes n
             JOIN embeddings e ON e.note_id = n.path
             JOIN knowledge_embedding_provenance p
               ON p.path = e.note_id AND p.kind = 'note' AND p.model = ?2
             WHERE n.vault_id = ?1 AND n.deleted = 0 AND length(e.vector) = ?4
             ORDER BY n.id",
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

    let rows = stmt
        .query_map(params![vault_id, sig, slice_bytes, full_bytes], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

    let mut out = Vec::new();
    for row in rows {
        let (note_uid, source_hash, blob) = row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        if let Some(vector) = slice_and_normalize_f32(&blob, dim) {
            out.push(LoadedNoteVector {
                note_uid,
                source_hash,
                vector,
            });
        }
    }
    Ok(out)
}

/// Loads ONLY current EmbeddingGemma block chunk vectors mapped to live `knowledge_blocks.id`.
/// Prefers `block_vectors_i8` (768 bytes) and falls back to `block_embeddings` (3072 bytes).
/// NEVER selects `block_embeddings.text` or `knowledge_blocks.text`.
pub fn load_gemma_block_vectors(
    conn: &Connection,
    vault_id: &str,
    note_uid_to_idx: &HashMap<String, usize>,
    dim: usize,
) -> Result<Vec<(usize, String, Vec<f32>)>, String> {
    let sig = gemma::MODEL_SIGNATURE;
    let has_source_hash = has_column(conn, "block_vectors_i8", "source_hash");
    let i8_hash_cond = if has_source_hash {
        "AND (b.source_hash IS NULL OR p.hash = b.source_hash)"
    } else {
        ""
    };
    let i8_full = gemma::DIMENSIONS as i64;
    let f32_full = (gemma::DIMENSIONS * 4) as i64;

    let mut seen_blocks: HashSet<String> = HashSet::new();
    let mut out: Vec<(usize, String, Vec<f32>)> = Vec::new();

    // 1. Preferred: block_vectors_i8
    let i8_sql = format!(
        "SELECT n.id, kb.id, b.scale, substr(b.vector, 1, ?3)
         FROM block_vectors_i8 b
         JOIN knowledge_notes n ON n.path = b.note_id AND n.vault_id = ?1 AND n.deleted = 0
         JOIN knowledge_chunk_blocks m ON m.note_id = n.id AND m.chunk_id = b.block_id AND m.model = ?2
         JOIN knowledge_blocks kb ON kb.id = m.block_id AND kb.deleted = 0
         JOIN knowledge_embedding_provenance p
           ON p.path = b.note_id AND p.kind = 'block_i8' AND p.model = ?2 {i8_hash_cond}
         WHERE length(b.vector) = ?4
         ORDER BY n.id, kb.ordinal, m.chunk_id"
    );
    {
        let mut stmt = conn
            .prepare_cached(&i8_sql)
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let rows = stmt
            .query_map(params![vault_id, sig, dim as i64, i8_full], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                ))
            })
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        for row in rows {
            let (note_uid, block_uid, scale, blob) =
                row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let Some(&parent_idx) = note_uid_to_idx.get(&note_uid) else {
                continue;
            };
            if seen_blocks.contains(&block_uid) {
                continue;
            }
            if let Some(vec) = slice_and_normalize_i8(&blob, scale as f32, dim) {
                seen_blocks.insert(block_uid.clone());
                out.push((parent_idx, block_uid, vec));
            }
        }
    }

    // 2. Fallback: legacy EmbeddingGemma f32 block_embeddings (never reads `b.text`).
    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT n.id, kb.id, substr(b.vector, 1, ?3)
                 FROM block_embeddings b
                 JOIN knowledge_notes n ON n.path = b.note_id AND n.vault_id = ?1 AND n.deleted = 0
                 JOIN knowledge_chunk_blocks m ON m.note_id = n.id AND m.chunk_id = b.block_id AND m.model = ?2
                 JOIN knowledge_blocks kb ON kb.id = m.block_id AND kb.deleted = 0
                 JOIN knowledge_embedding_provenance p
                   ON p.path = b.note_id AND p.kind = 'block' AND p.model = ?2
                 WHERE length(b.vector) = ?4
                 ORDER BY n.id, kb.ordinal, m.chunk_id",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let rows = stmt
            .query_map(params![vault_id, sig, (dim * 4) as i64, f32_full], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        for row in rows {
            let (note_uid, block_uid, blob) = row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let Some(&parent_idx) = note_uid_to_idx.get(&note_uid) else {
                continue;
            };
            if seen_blocks.contains(&block_uid) {
                continue;
            }
            if let Some(vec) = slice_and_normalize_f32(&blob, dim) {
                seen_blocks.insert(block_uid.clone());
                out.push((parent_idx, block_uid, vec));
            }
        }
    }

    Ok(out)
}

/// Persists projection results in short batched transactions (`<= 2,000` rows/tx).
/// Writes `neural_projection_meta` last so partial writes are never exposed as complete.
pub fn write_projection_batches<F>(
    mut open_write_conn: F,
    vault_id: &str,
    meta: &ProjectionMeta,
    note_coords: &[NoteCoordRow],
    block_coords: &[BlockCoordRow],
) -> Result<(), String>
where
    F: FnMut() -> Result<Connection, String>,
{
    let new_note_uids: HashSet<&str> = note_coords.iter().map(|r| r.note_uid.as_str()).collect();
    let new_block_uids: HashSet<&str> = block_coords.iter().map(|r| r.block_uid.as_str()).collect();

    // Remove obsolete UUIDs in short batched transactions.
    {
        let conn = open_write_conn()?;
        let stale_notes: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT note_uid FROM neural_note_coords WHERE vault_id = ?1")
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let rows = stmt
                .query_map([vault_id], |r| r.get::<_, String>(0))
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let mut out = Vec::new();
            for row in rows {
                let uid = row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                if !new_note_uids.contains(uid.as_str()) {
                    out.push(uid);
                }
            }
            out
        };
        let stale_blocks: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT block_uid FROM neural_block_coords WHERE vault_id = ?1")
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let rows = stmt
                .query_map([vault_id], |r| r.get::<_, String>(0))
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let mut out = Vec::new();
            for row in rows {
                let uid = row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                if !new_block_uids.contains(uid.as_str()) {
                    out.push(uid);
                }
            }
            out
        };
        drop(conn);

        for chunk in stale_notes.chunks(WRITE_BATCH_ROWS) {
            let _writing = crate::offload::writing();
            let conn = open_write_conn()?;
            let tx = crate::db::begin_immediate(&conn)?;
            {
                let mut del = tx
                    .prepare_cached(
                        "DELETE FROM neural_note_coords WHERE vault_id = ?1 AND note_uid = ?2",
                    )
                    .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                for uid in chunk {
                    del.execute(params![vault_id, uid])
                        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                }
            }
            tx.commit().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        }

        for chunk in stale_blocks.chunks(WRITE_BATCH_ROWS) {
            let _writing = crate::offload::writing();
            let conn = open_write_conn()?;
            let tx = crate::db::begin_immediate(&conn)?;
            {
                let mut del = tx
                    .prepare_cached(
                        "DELETE FROM neural_block_coords WHERE vault_id = ?1 AND block_uid = ?2",
                    )
                    .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                for uid in chunk {
                    del.execute(params![vault_id, uid])
                        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
                }
            }
            tx.commit().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        }
    }

    // Upsert note coords in batches.
    for chunk in note_coords.chunks(WRITE_BATCH_ROWS) {
        let _writing = crate::offload::writing();
        let conn = open_write_conn()?;
        let tx = crate::db::begin_immediate(&conn)?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO neural_note_coords (vault_id, note_uid, x, y, z, source_hash)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(vault_id, note_uid) DO UPDATE SET
                       x = excluded.x, y = excluded.y, z = excluded.z,
                       source_hash = excluded.source_hash",
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            for r in chunk {
                stmt.execute(params![
                    vault_id,
                    r.note_uid,
                    r.x as f64,
                    r.y as f64,
                    r.z as f64,
                    r.source_hash
                ])
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            }
        }
        tx.commit().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    }

    // Upsert block coords in batches.
    for chunk in block_coords.chunks(WRITE_BATCH_ROWS) {
        let _writing = crate::offload::writing();
        let conn = open_write_conn()?;
        let tx = crate::db::begin_immediate(&conn)?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO neural_block_coords (vault_id, block_uid, note_uid, dx, dy, dz)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(vault_id, block_uid) DO UPDATE SET
                       note_uid = excluded.note_uid,
                       dx = excluded.dx, dy = excluded.dy, dz = excluded.dz",
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            for r in chunk {
                stmt.execute(params![
                    vault_id,
                    r.block_uid,
                    r.note_uid,
                    r.dx as f64,
                    r.dy as f64,
                    r.dz as f64
                ])
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            }
        }
        tx.commit().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    }

    // Commit meta row last.
    {
        let _writing = crate::offload::writing();
        let conn = open_write_conn()?;
        let tx = crate::db::begin_immediate(&conn)?;
        tx.execute(
            "INSERT INTO neural_projection_meta (
                vault_id, model_signature, proj_version, matryoshka_dim, layout_kind,
                embedded_note_count, embedded_block_count, state_fingerprint, computed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(vault_id) DO UPDATE SET
                model_signature = excluded.model_signature,
                proj_version = excluded.proj_version,
                matryoshka_dim = excluded.matryoshka_dim,
                layout_kind = excluded.layout_kind,
                embedded_note_count = excluded.embedded_note_count,
                embedded_block_count = excluded.embedded_block_count,
                state_fingerprint = excluded.state_fingerprint,
                computed_at = excluded.computed_at",
            params![
                vault_id,
                meta.model_signature,
                meta.proj_version as i64,
                meta.matryoshka_dim as i64,
                meta.layout_kind,
                meta.embedded_note_count as i64,
                meta.embedded_block_count as i64,
                meta.state_fingerprint,
                meta.computed_at
            ],
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        tx.commit().map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    }

    Ok(())
}

/// Joins UUID-keyed cached coordinates with live `knowledge_notes`, `knowledge_blocks`,
/// and `graph_node_degree` so renames/moves/degree updates reflect without recomputing UMAP.
pub fn build_snapshot_and_payload(
    conn: &Connection,
    vault_id: &str,
    vault_root: &str,
    inspection: &CacheInspection,
    include_blocks: bool,
    computing: bool,
) -> Result<(VaultSnapshot, NeuralProjectionPayload), String> {
    let mut flags = 0u32;
    if inspection.gemma_available {
        flags |= FLAG_GEMMA_AVAILABLE;
    }
    if computing {
        flags |= FLAG_COMPUTING;
    }
    if inspection.stale {
        flags |= FLAG_STALE;
    }

    let Some(ref meta) = inspection.meta else {
        let header = NeuralProjectionHeader {
            projection_version: 0,
            note_count: 0,
            block_count: 0,
            folder_count: 0,
            total_vault_notes: inspection.total_vault_notes,
            embedded_note_count: inspection.embedded_note_count,
            flags,
            matryoshka_dim: inspection.desired_dim,
            computed_at_sec: 0,
        };
        let payload = NeuralProjectionPayload {
            header,
            note_xyz: Vec::new(),
            note_folder_idx: Vec::new(),
            note_folder_hash: Vec::new(),
            note_timestamp_sec: Vec::new(),
            note_degree: Vec::new(),
            block_parent_idx: Vec::new(),
            block_delta_xyz: Vec::new(),
        };
        let snapshot = VaultSnapshot {
            projection_version: 0,
            note_uids: Vec::new(),
            block_slots: Vec::new(),
            folders: Vec::new(),
            note_path_to_idx: HashMap::new(),
            includes_blocks: include_blocks,
        };
        return Ok((snapshot, payload));
    };

    // Only serve cached coords if they come from the current EmbeddingGemma signature.
    if meta.model_signature != gemma::MODEL_SIGNATURE {
        let header = NeuralProjectionHeader {
            projection_version: meta.proj_version,
            note_count: 0,
            block_count: 0,
            folder_count: 0,
            total_vault_notes: inspection.total_vault_notes,
            embedded_note_count: inspection.embedded_note_count,
            flags: flags | FLAG_STALE,
            matryoshka_dim: inspection.desired_dim,
            computed_at_sec: 0,
        };
        let payload = NeuralProjectionPayload {
            header,
            note_xyz: Vec::new(),
            note_folder_idx: Vec::new(),
            note_folder_hash: Vec::new(),
            note_timestamp_sec: Vec::new(),
            note_degree: Vec::new(),
            block_parent_idx: Vec::new(),
            block_delta_xyz: Vec::new(),
        };
        let snapshot = VaultSnapshot {
            projection_version: meta.proj_version,
            note_uids: Vec::new(),
            block_slots: Vec::new(),
            folders: Vec::new(),
            note_path_to_idx: HashMap::new(),
            includes_blocks: include_blocks,
        };
        return Ok((snapshot, payload));
    }

    if meta.layout_kind == "geometric_fallback" {
        flags |= FLAG_GEOMETRIC_FALLBACK;
    }

    let mut note_uids: Vec<String> = Vec::new();
    let mut note_uid_to_idx: HashMap<String, u32> = HashMap::new();
    let mut note_path_to_idx: HashMap<String, u32> = HashMap::new();
    let mut note_xyz: Vec<f32> = Vec::new();
    let mut note_folder_idx: Vec<u32> = Vec::new();
    let mut note_timestamp_sec: Vec<u32> = Vec::new();
    let mut note_degree: Vec<u32> = Vec::new();

    let mut folder_counts: HashMap<String, u32> = HashMap::new();
    let mut note_folders_raw: Vec<String> = Vec::new();

    {
        let mut stmt = conn
            .prepare_cached(
                "SELECT c.note_uid, c.x, c.y, c.z,
                        n.path, COALESCE(n.parent_rel, ''),
                        COALESCE(n.mtime_ns / 1000000000, n.updated_at, 0),
                        COALESCE(d.degree, 0)
                 FROM neural_note_coords c
                 JOIN knowledge_notes n
                   ON n.vault_id = c.vault_id AND n.id = c.note_uid AND n.deleted = 0
                 LEFT JOIN graph_node_degree d
                   ON d.vault_id = c.vault_id AND d.note_id = n.path
                 WHERE c.vault_id = ?1
                 ORDER BY c.note_uid",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

        let rows = stmt
            .query_map([vault_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

        for row in rows {
            let (uid, x, y, z, path, parent_rel, ts, deg) =
                row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let idx = note_uids.len() as u32;
            note_uid_to_idx.insert(uid.clone(), idx);
            let norm_abs = normalize_lookup_path(&path);
            note_path_to_idx.insert(norm_abs.clone(), idx);
            if let Some(rel) = note_rel_from_path(&path, vault_root) {
                note_path_to_idx.insert(rel, idx);
            }
            note_uids.push(uid);

            let fx = if x.is_finite() { (x as f32).clamp(-1.0, 1.0) } else { 0.0 };
            let fy = if y.is_finite() { (y as f32).clamp(-1.0, 1.0) } else { 0.0 };
            let fz = if z.is_finite() { (z as f32).clamp(-1.0, 1.0) } else { 0.0 };
            note_xyz.push(fx);
            note_xyz.push(fy);
            note_xyz.push(fz);

            let folder_rel = normalize_folder_rel(Some(&parent_rel));
            *folder_counts.entry(folder_rel.clone()).or_insert(0) += 1;
            note_folders_raw.push(folder_rel);

            note_timestamp_sec.push(ts.clamp(0, u32::MAX as i64) as u32);
            note_degree.push(deg.clamp(0, u32::MAX as i64) as u32);
        }
    }

    let mut folder_paths: Vec<String> = folder_counts.keys().cloned().collect();
    folder_paths.sort();

    let mut folder_path_to_idx: HashMap<String, u32> = HashMap::with_capacity(folder_paths.len());
    let mut folders: Vec<NeuralFolderEntry> = Vec::with_capacity(folder_paths.len());
    let mut note_folder_hash: Vec<u32> = Vec::with_capacity(folder_paths.len());

    for (i, fp) in folder_paths.into_iter().enumerate() {
        let idx = i as u32;
        let count = folder_counts.get(&fp).copied().unwrap_or(0);
        note_folder_hash.push(fnv1a_32(&fp));
        folders.push(NeuralFolderEntry {
            index: idx,
            name: folder_display_name(&fp),
            path: fp.clone(),
            count,
        });
        folder_path_to_idx.insert(fp, idx);
    }

    note_folder_idx.reserve(note_folders_raw.len());
    for fp in &note_folders_raw {
        note_folder_idx.push(folder_path_to_idx.get(fp).copied().unwrap_or(0));
    }

    let mut block_parent_idx: Vec<u32> = Vec::new();
    let mut block_delta_xyz: Vec<f32> = Vec::new();
    let mut block_slots: Vec<(String, u32)> = Vec::new();

    if include_blocks && !note_uids.is_empty() {
        let mut stmt = conn
            .prepare_cached(
                "SELECT bc.block_uid, bc.note_uid, bc.dx, bc.dy, bc.dz
                 FROM neural_block_coords bc
                 JOIN knowledge_blocks kb ON kb.id = bc.block_uid AND kb.deleted = 0
                 JOIN knowledge_notes n
                   ON n.id = bc.note_uid AND n.vault_id = bc.vault_id AND n.deleted = 0
                 WHERE bc.vault_id = ?1
                 ORDER BY bc.note_uid, bc.block_uid",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let rows = stmt
            .query_map([vault_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, f64>(4)?,
                ))
            })
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        for row in rows {
            let (block_uid, note_uid, dx, dy, dz) =
                row.map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let Some(&parent_idx) = note_uid_to_idx.get(&note_uid) else {
                continue;
            };
            block_slots.push((block_uid, parent_idx));
            block_parent_idx.push(parent_idx);
            block_delta_xyz.push(if dx.is_finite() { dx as f32 } else { 0.0 });
            block_delta_xyz.push(if dy.is_finite() { dy as f32 } else { 0.0 });
            block_delta_xyz.push(if dz.is_finite() { dz as f32 } else { 0.0 });
        }
    }

    if !note_uids.is_empty() {
        flags |= FLAG_CACHED_READY;
    }

    let header = NeuralProjectionHeader {
        projection_version: meta.proj_version,
        note_count: note_uids.len() as u32,
        block_count: block_parent_idx.len() as u32,
        folder_count: folders.len() as u32,
        total_vault_notes: inspection.total_vault_notes,
        embedded_note_count: inspection.embedded_note_count,
        flags,
        matryoshka_dim: meta.matryoshka_dim,
        computed_at_sec: meta.computed_at.clamp(0, u32::MAX as i64) as u32,
    };

    let payload = NeuralProjectionPayload {
        header,
        note_xyz,
        note_folder_idx,
        note_folder_hash,
        note_timestamp_sec,
        note_degree,
        block_parent_idx,
        block_delta_xyz,
    };

    let snapshot = VaultSnapshot {
        projection_version: meta.proj_version,
        note_uids,
        block_slots,
        folders,
        note_path_to_idx,
        includes_blocks: include_blocks,
    };

    Ok((snapshot, payload))
}

/// Resolves `active_note_path` (absolute or vault-relative) against a snapshot's path map.
pub fn resolve_active_note_index(
    snapshot: &VaultSnapshot,
    vault_root: &str,
    active_note_path: Option<&str>,
) -> Option<u32> {
    let raw = active_note_path?;
    if raw.trim().is_empty() {
        return None;
    }
    let norm = normalize_lookup_path(raw);
    if let Some(&idx) = snapshot.note_path_to_idx.get(&norm) {
        return Some(idx);
    }
    if let Some(rel) = note_rel_from_path(raw, vault_root) {
        if let Some(&idx) = snapshot.note_path_to_idx.get(&rel) {
            return Some(idx);
        }
    }
    // Try stripping leading slash for vault-relative inputs.
    if let Some(stripped) = norm.strip_prefix('/') {
        if let Some(&idx) = snapshot.note_path_to_idx.get(stripped) {
            return Some(idx);
        }
    }
    None
}

//! `PRN1` binary encoder/decoder and privacy-safe hover metadata types for Neural View.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub const PRN1_MAGIC: [u8; 4] = *b"PRN1";
pub const PRN1_FORMAT_VERSION: u32 = 1;
pub const PRN1_HEADER_BYTES: usize = 48;

pub const FLAG_CACHED_READY: u32 = 1 << 0;
pub const FLAG_COMPUTING: u32 = 1 << 1;
pub const FLAG_STALE: u32 = 1 << 2;
pub const FLAG_GEOMETRIC_FALLBACK: u32 = 1 << 3;
pub const FLAG_GEMMA_AVAILABLE: u32 = 1 << 4;

pub const MAX_HOVER_INDICES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeuralProjectionHeader {
    pub projection_version: u64,
    pub note_count: u32,
    pub block_count: u32,
    pub folder_count: u32,
    pub total_vault_notes: u32,
    pub embedded_note_count: u32,
    pub flags: u32,
    pub matryoshka_dim: u32,
    pub computed_at_sec: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NeuralProjectionPayload {
    pub header: NeuralProjectionHeader,
    /// Interleaved `x, y, z` normalized to `[-1, 1]` (`note_count * 3`).
    pub note_xyz: Vec<f32>,
    /// Index into `note_folder_hash` (`note_count`).
    pub note_folder_idx: Vec<u32>,
    /// FNV-1a 32-bit hash of normalized folder path (`folder_count`).
    pub note_folder_hash: Vec<u32>,
    /// Unix seconds (`mtime_ns / 1_000_000_000`, fallback `updated_at`) (`note_count`).
    pub note_timestamp_sec: Vec<u32>,
    /// Graph node degree from `graph_node_degree` (`0` if absent) (`note_count`).
    pub note_degree: Vec<u32>,
    /// Parent note index (`0..note_count`) (`block_count`).
    pub block_parent_idx: Vec<u32>,
    /// Interleaved `dx, dy, dz` local satellite offsets relative to parent note (`block_count * 3`).
    pub block_delta_xyz: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralFolderEntry {
    pub index: u32,
    pub path: String,
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralFoldersPayload {
    pub stale: bool,
    pub projection_version: u64,
    pub active_note_index: Option<u32>,
    pub folders: Vec<NeuralFolderEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralHoverMetaItem {
    pub index: u32,
    pub kind: String,
    pub note_path: String,
    pub title: String,
    pub folder: String,
    pub updated_at_sec: u64,
    pub block_heading: Option<String>,
    pub block_anchor: Option<String>,
    pub block_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NeuralHoverMetaPayload {
    pub stale: bool,
    pub items: Vec<NeuralHoverMetaItem>,
}

/// FNV-1a 32-bit hash for normalized folder paths.
pub fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in input.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Normalizes a folder relative path to forward slashes with no leading/trailing slashes.
pub fn normalize_folder_rel(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return String::new();
    };
    s.trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string()
}

/// Display name for a normalized folder path.
pub fn folder_display_name(normalized_rel: &str) -> String {
    if normalized_rel.is_empty() {
        return String::new();
    }
    normalized_rel
        .rsplit('/')
        .next()
        .unwrap_or(normalized_rel)
        .to_string()
}

/// Encodes a [`NeuralProjectionPayload`] into the exact 48-byte-header `PRN1` layout.
pub fn encode_prn1(payload: &NeuralProjectionPayload) -> Result<Vec<u8>, String> {
    let h = &payload.header;
    let note_count = h.note_count as usize;
    let block_count = h.block_count as usize;
    let folder_count = h.folder_count as usize;

    if payload.note_xyz.len() != note_count * 3 {
        return Err(format!(
            "STORAGE_ERROR: PRN1 noteXYZ length mismatch: expected {}, got {}",
            note_count * 3,
            payload.note_xyz.len()
        ));
    }
    if payload.note_folder_idx.len() != note_count {
        return Err("STORAGE_ERROR: PRN1 noteFolderIdx length mismatch".into());
    }
    if payload.note_folder_hash.len() != folder_count {
        return Err("STORAGE_ERROR: PRN1 noteFolderHash length mismatch".into());
    }
    if payload.note_timestamp_sec.len() != note_count {
        return Err("STORAGE_ERROR: PRN1 noteTimestampSec length mismatch".into());
    }
    if payload.note_degree.len() != note_count {
        return Err("STORAGE_ERROR: PRN1 noteDegree length mismatch".into());
    }
    if payload.block_parent_idx.len() != block_count {
        return Err("STORAGE_ERROR: PRN1 blockParentIdx length mismatch".into());
    }
    if payload.block_delta_xyz.len() != block_count * 3 {
        return Err("STORAGE_ERROR: PRN1 blockDeltaXYZ length mismatch".into());
    }

    let total_bytes = PRN1_HEADER_BYTES
        + (note_count * 3
            + note_count
            + folder_count
            + note_count
            + note_count
            + block_count
            + block_count * 3)
            * 4;
    let mut out = Vec::with_capacity(total_bytes);

    // 48-byte little-endian header.
    out.extend_from_slice(&PRN1_MAGIC); // 0..4
    out.extend_from_slice(&PRN1_FORMAT_VERSION.to_le_bytes()); // 4..8
    out.extend_from_slice(&h.projection_version.to_le_bytes()); // 8..16
    out.extend_from_slice(&h.note_count.to_le_bytes()); // 16..20
    out.extend_from_slice(&h.block_count.to_le_bytes()); // 20..24
    out.extend_from_slice(&h.folder_count.to_le_bytes()); // 24..28
    out.extend_from_slice(&h.total_vault_notes.to_le_bytes()); // 28..32
    out.extend_from_slice(&h.embedded_note_count.to_le_bytes()); // 32..36
    out.extend_from_slice(&h.flags.to_le_bytes()); // 36..40
    out.extend_from_slice(&h.matryoshka_dim.to_le_bytes()); // 40..44
    out.extend_from_slice(&h.computed_at_sec.to_le_bytes()); // 44..48
    debug_assert_eq!(out.len(), PRN1_HEADER_BYTES);

    // Sections in exact IPC_CONTRACT.md order.
    for &v in &payload.note_xyz {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.note_folder_idx {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.note_folder_hash {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.note_timestamp_sec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.note_degree {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.block_parent_idx {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for &v in &payload.block_delta_xyz {
        out.extend_from_slice(&v.to_le_bytes());
    }

    Ok(out)
}

/// Decodes a `PRN1` buffer back into a [`NeuralProjectionPayload`].
#[cfg(test)]
pub fn decode_prn1(bytes: &[u8]) -> Result<NeuralProjectionPayload, String> {
    if bytes.len() < PRN1_HEADER_BYTES {
        return Err("INVALID_INPUT: PRN1 buffer too short".into());
    }
    if bytes[0..4] != PRN1_MAGIC {
        return Err("INVALID_INPUT: PRN1 magic mismatch".into());
    }
    let read_u32 = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
    let read_u64 = |off: usize| u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());

    let format_version = read_u32(4);
    if format_version != PRN1_FORMAT_VERSION {
        return Err(format!("INVALID_INPUT: unsupported PRN1 version {format_version}"));
    }
    let header = NeuralProjectionHeader {
        projection_version: read_u64(8),
        note_count: read_u32(16),
        block_count: read_u32(20),
        folder_count: read_u32(24),
        total_vault_notes: read_u32(28),
        embedded_note_count: read_u32(32),
        flags: read_u32(36),
        matryoshka_dim: read_u32(40),
        computed_at_sec: read_u32(44),
    };

    let n = header.note_count as usize;
    let b = header.block_count as usize;
    let f = header.folder_count as usize;
    let expected = PRN1_HEADER_BYTES + (n * 3 + n + f + n + n + b + b * 3) * 4;
    if bytes.len() != expected {
        return Err(format!(
            "INVALID_INPUT: PRN1 length mismatch: expected {expected}, got {}",
            bytes.len()
        ));
    }

    let mut pos = PRN1_HEADER_BYTES;
    let take_f32 = |pos: &mut usize, count: usize| -> Vec<f32> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(f32::from_le_bytes(bytes[*pos..*pos + 4].try_into().unwrap()));
            *pos += 4;
        }
        out
    };
    let take_u32 = |pos: &mut usize, count: usize| -> Vec<u32> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(u32::from_le_bytes(bytes[*pos..*pos + 4].try_into().unwrap()));
            *pos += 4;
        }
        out
    };

    let note_xyz = take_f32(&mut pos, n * 3);
    let note_folder_idx = take_u32(&mut pos, n);
    let note_folder_hash = take_u32(&mut pos, f);
    let note_timestamp_sec = take_u32(&mut pos, n);
    let note_degree = take_u32(&mut pos, n);
    let block_parent_idx = take_u32(&mut pos, b);
    let block_delta_xyz = take_f32(&mut pos, b * 3);

    Ok(NeuralProjectionPayload {
        header,
        note_xyz,
        note_folder_idx,
        note_folder_hash,
        note_timestamp_sec,
        note_degree,
        block_parent_idx,
        block_delta_xyz,
    })
}

/// Validates `get_neural_hover_meta` arguments.
pub fn validate_hover_request(kind: &str, indices: &[u32]) -> Result<(), String> {
    if kind != "note" && kind != "block" {
        return Err("INVALID_INPUT: kind must be \"note\" or \"block\"".into());
    }
    if indices.len() > MAX_HOVER_INDICES {
        return Err(format!(
            "INVALID_INPUT: indices must contain at most {MAX_HOVER_INDICES} items"
        ));
    }
    Ok(())
}

/// Formats `knowledge_blocks.heading_path` (stored as JSON array string) into `"A > B"`.
fn format_heading_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parts) = serde_json::from_str::<Vec<String>>(trimmed) {
        let filtered: Vec<&str> = parts.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if filtered.is_empty() {
            return None;
        }
        return Some(filtered.join(" > "));
    }
    Some(trimmed.to_string())
}

/// Privacy-safe hover metadata lookup.
///
/// INVARIANT: Never selects `kb.text` or `block_embeddings.text`.
pub fn query_hover_meta_items(
    conn: &Connection,
    vault_id: &str,
    note_uids: &[String],
    block_slots: &[(String, u32)],
    kind: &str,
    indices: &[u32],
) -> Result<Vec<NeuralHoverMetaItem>, String> {
    validate_hover_request(kind, indices)?;
    if indices.is_empty() {
        return Ok(Vec::new());
    }

    let mut items = Vec::with_capacity(indices.len());

    if kind == "note" {
        let mut stmt = conn
            .prepare_cached(
                "SELECT n.path, n.title, COALESCE(n.parent_rel, ''),
                        COALESCE(n.mtime_ns / 1000000000, n.updated_at, 0)
                 FROM knowledge_notes n
                 WHERE n.vault_id = ?1 AND n.id = ?2 AND n.deleted = 0",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

        for &idx in indices {
            let Some(note_uid) = note_uids.get(idx as usize) else {
                continue;
            };
            let row = stmt
                .query_row(params![vault_id, note_uid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .optional()
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            if let Some((note_path, title, parent_rel, ts)) = row {
                items.push(NeuralHoverMetaItem {
                    index: idx,
                    kind: "note".to_string(),
                    note_path,
                    title,
                    folder: normalize_folder_rel(Some(&parent_rel)),
                    updated_at_sec: ts.max(0) as u64,
                    block_heading: None,
                    block_anchor: None,
                    block_line: None,
                });
            }
        }
    } else {
        // Never select kb.text or block_embeddings.text.
        let mut stmt = conn
            .prepare_cached(
                "SELECT n.path, n.title, COALESCE(n.parent_rel, ''),
                        COALESCE(n.mtime_ns / 1000000000, n.updated_at, 0),
                        kb.heading_path, kb.anchor, kb.start_line
                 FROM knowledge_blocks kb
                 JOIN knowledge_notes n ON n.id = kb.note_id
                 WHERE n.vault_id = ?1 AND kb.id = ?2 AND kb.deleted = 0 AND n.deleted = 0",
            )
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;

        for &idx in indices {
            let Some((block_uid, _parent_idx)) = block_slots.get(idx as usize) else {
                continue;
            };
            let row = stmt
                .query_row(params![vault_id, block_uid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                })
                .optional()
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            if let Some((note_path, title, parent_rel, ts, heading_raw, anchor, start_line)) = row {
                let block_anchor = anchor.and_then(|a| {
                    let t = a.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                });
                items.push(NeuralHoverMetaItem {
                    index: idx,
                    kind: "block".to_string(),
                    note_path,
                    title,
                    folder: normalize_folder_rel(Some(&parent_rel)),
                    updated_at_sec: ts.max(0) as u64,
                    block_heading: format_heading_path(&heading_raw),
                    block_anchor,
                    block_line: Some(start_line.max(0) as u32),
                });
            }
        }
    }

    Ok(items)
}

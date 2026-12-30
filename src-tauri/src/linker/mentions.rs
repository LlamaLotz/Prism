//! Read-only unlinked mention scanning for high-scale vaults.
//!
//! The scanner never builds an in-memory title dictionary: at each word start
//! it seeks the greatest title/alias `<=` the remaining text through the
//! vault-scoped `COLLATE NOCASE` indexes, shortening the probe to the common
//! prefix when the candidate is not a prefix. A few B-tree seeks therefore find
//! the longest match without loading every note title into memory.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::auto_linker::{
    convert_mentions_to_utf16, extract_ignored_ranges, is_linkworthy, is_word_boundary,
    merge_ranges, overlaps_ignored, LinkMention, TextRange,
};

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScanNoteMentionsRequest {
    pub note_path: String,
    pub content: String,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NoteMention {
    pub target_note_id: String,
    pub target_title: String,
    pub matched_text: String,
    pub start: usize,
    pub end: usize,
    pub ambiguous: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetIncomingMentionsRequest {
    pub note_path: String,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IncomingMention {
    pub source_path: String,
    pub source_title: String,
    pub start_line: i64,
    pub end_line: i64,
    pub matched_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IncomingMentionsPage {
    pub items: Vec<IncomingMention>,
    pub truncated: bool,
}

/// Maximum bytes of text considered at one match position.
const PROBE_BYTES: usize = 200;
/// Hard stop for pathological collation loops.
const MAX_SEEK_STEPS: usize = 128;

// Exact SQL strings kept as constants so query-plan tests exercise the same
// statements production uses.
const TITLE_SEEK_LE_SQL: &str = "SELECT n.id, n.path, n.title
     FROM knowledge_notes n
     WHERE n.vault_id=?1 AND n.deleted=0 AND n.title COLLATE NOCASE <= ?2
     ORDER BY n.title COLLATE NOCASE DESC
     LIMIT 1";
const TITLE_SEEK_LT_SQL: &str = "SELECT n.id, n.path, n.title
     FROM knowledge_notes n
     WHERE n.vault_id=?1 AND n.deleted=0 AND n.title COLLATE NOCASE < ?2
     ORDER BY n.title COLLATE NOCASE DESC
     LIMIT 1";
const ALIAS_SEEK_LE_SQL: &str = "SELECT a.note_id, a.alias, n.id, n.path, n.title
     FROM aliases a INDEXED BY idx_aliases_alias_nocase
     JOIN knowledge_notes n ON n.path=a.note_id AND n.vault_id=?1 AND n.deleted=0
     WHERE a.alias COLLATE NOCASE <= ?2
     ORDER BY a.alias COLLATE NOCASE DESC
     LIMIT 1";
const ALIAS_SEEK_LT_SQL: &str = "SELECT a.note_id, a.alias, n.id, n.path, n.title
     FROM aliases a INDEXED BY idx_aliases_alias_nocase
     JOIN knowledge_notes n ON n.path=a.note_id AND n.vault_id=?1 AND n.deleted=0
     WHERE a.alias COLLATE NOCASE < ?2
     ORDER BY a.alias COLLATE NOCASE DESC
     LIMIT 1";
const ALIAS_SEEK_LE_FALLBACK_SQL: &str = "SELECT a.note_id, a.alias, n.id, n.path, n.title
     FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id
     WHERE n.vault_id=?1 AND n.deleted=0 AND a.alias COLLATE NOCASE <= ?2
     ORDER BY a.alias COLLATE NOCASE DESC
     LIMIT 1";
const ALIAS_SEEK_LT_FALLBACK_SQL: &str = "SELECT a.note_id, a.alias, n.id, n.path, n.title
     FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id
     WHERE n.vault_id=?1 AND n.deleted=0 AND a.alias COLLATE NOCASE < ?2
     ORDER BY a.alias COLLATE NOCASE DESC
     LIMIT 1";
const TITLE_EXACT_SQL: &str = "SELECT n.id, n.path, n.title
     FROM knowledge_notes n INDEXED BY idx_knowledge_notes_vault_title_nocase
     WHERE n.vault_id=?1 AND n.deleted=0 AND n.title = ?2 COLLATE NOCASE
     ORDER BY n.path, n.id
     LIMIT 60";
const ALIAS_EXACT_SQL: &str = "SELECT n.id, n.path, n.title, a.alias
     FROM aliases a INDEXED BY idx_aliases_alias_nocase
     JOIN knowledge_notes n ON n.path=a.note_id
     WHERE n.vault_id=?1 AND n.deleted=0 AND a.alias = ?2 COLLATE NOCASE
     ORDER BY n.path, n.id
     LIMIT 60";
const ALIAS_EXACT_FALLBACK_SQL: &str = "SELECT n.id, n.path, n.title, a.alias
     FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id
     WHERE n.vault_id=?1 AND n.deleted=0 AND a.alias = ?2 COLLATE NOCASE
     ORDER BY n.path, n.id
     LIMIT 60";
const NOTE_BY_PATH_SQL: &str = "SELECT id, path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0 AND path=?2 LIMIT 1";
const NOTE_BY_ID_SQL: &str = "SELECT id, path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0 AND id=?2 LIMIT 1";

fn ascii_lower(text: &str) -> String {
    text.to_ascii_lowercase()
}

fn chars_ascii_ci_eq(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// Case-insensitive (ASCII, matching SQLite NOCASE / Aho-Corasick) prefix test.
fn ascii_prefix_of(candidate: &str, text: &str) -> bool {
    let mut cand = candidate.chars();
    for ch in text.chars() {
        match cand.next() {
            None => return true,
            Some(c) if chars_ascii_ci_eq(c, ch) => {}
            Some(_) => return false,
        }
    }
    cand.next().is_none()
}

/// Byte length of the ASCII case-insensitive common prefix of `a` and `b`.
/// Always lands on a UTF-8 char boundary in both strings.
fn ascii_common_prefix_len(a: &str, b: &str) -> (usize, usize) {
    let mut ai = a.char_indices();
    let mut bi = b.char_indices();
    let mut a_len = 0usize;
    let mut b_len = 0usize;
    loop {
        match (ai.next(), bi.next()) {
            (Some((ap, ac)), Some((bp, bc))) if chars_ascii_ci_eq(ac, bc) => {
                a_len = ap + ac.len_utf8();
                b_len = bp + bc.len_utf8();
            }
            _ => break,
        }
    }
    (a_len, b_len)
}

fn ascii_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && ascii_prefix_of(a, b)
}

#[derive(Debug, Clone)]
struct SeekRow {
    id: String,
    path: String,
    title: String,
    text: String,
}

#[derive(Debug, Clone)]
struct ResolvedCandidate {
    target_note_id: String,
    target_path: String,
    target_title: String,
    ambiguous: bool,
}

fn seek_title(
    conn: &Connection,
    vault_id: &str,
    bound: &str,
    strict: bool,
) -> Result<Option<SeekRow>, String> {
    let sql = if strict {
        TITLE_SEEK_LT_SQL
    } else {
        TITLE_SEEK_LE_SQL
    };
    conn.query_row(sql, params![vault_id, bound], |r| {
        let id: String = r.get(0)?;
        let path: String = r.get(1)?;
        let title: String = r.get(2)?;
        Ok(SeekRow {
            id,
            path,
            title: title.clone(),
            text: title,
        })
    })
    .optional()
    .map_err(|e| e.to_string())
}

fn alias_index_available(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_aliases_alias_nocase')",
        [],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn seek_alias(
    conn: &Connection,
    vault_id: &str,
    bound: &str,
    strict: bool,
    indexed: bool,
) -> Result<Option<SeekRow>, String> {
    let sql = match (strict, indexed) {
        (true, true) => ALIAS_SEEK_LT_SQL,
        (false, true) => ALIAS_SEEK_LE_SQL,
        (true, false) => ALIAS_SEEK_LT_FALLBACK_SQL,
        (false, false) => ALIAS_SEEK_LE_FALLBACK_SQL,
    };
    conn.query_row(sql, params![vault_id, bound], |r| {
        let id: String = r.get(2)?;
        let path: String = r.get(3)?;
        let title: String = r.get(4)?;
        let alias: String = r.get(1)?;
        Ok(SeekRow {
            id,
            path,
            title,
            text: alias,
        })
    })
    .optional()
    .map_err(|e| e.to_string())
}

/// Finds the longest link-worthy title/alias that is an ASCII
/// case-insensitive prefix of `text` using at most a few index seeks.
fn find_prefix_candidate(
    conn: &Connection,
    vault_id: &str,
    text: &str,
    alias: bool,
    alias_indexed: bool,
) -> Result<Option<SeekRow>, String> {
    let mut bound = text.to_string();
    let mut strict = false;
    for _ in 0..MAX_SEEK_STEPS {
        if bound.is_empty() {
            return Ok(None);
        }
        let candidate = if alias {
            seek_alias(conn, vault_id, &bound, strict, alias_indexed)?
        } else {
            seek_title(conn, vault_id, &bound, strict)?
        };
        let Some(candidate) = candidate else {
            return Ok(None);
        };
        if ascii_prefix_of(&candidate.text, &bound) {
            if is_linkworthy(&candidate.text) && !candidate.text.trim().is_empty() {
                return Ok(Some(candidate));
            }
            // Skip low-information titles and keep looking strictly below it.
            if strict && ascii_eq(&candidate.text, &bound) {
                return Ok(None);
            }
            bound = candidate.text;
            strict = true;
            continue;
        }
        let (_, common_bound_len) = ascii_common_prefix_len(&candidate.text, &bound);
        if common_bound_len == 0 || common_bound_len >= bound.len() {
            return Ok(None);
        }
        bound.truncate(common_bound_len);
        strict = false;
    }
    Ok(None)
}

fn notes_matching_text(
    conn: &Connection,
    vault_id: &str,
    text: &str,
    alias_indexed: bool,
) -> Result<Vec<(String, String, String, bool)>, String> {
    // (id, path, display title, display is alias)
    let mut out: Vec<(String, String, String, bool)> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut stmt = conn.prepare(TITLE_EXACT_SQL).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![vault_id, text], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (id, path, title) = row.map_err(|e| e.to_string())?;
        if seen.insert(id.clone(), out.len()).is_none() {
            out.push((id, path, title, false));
        }
    }
    let has_aliases: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='aliases')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_aliases {
        let alias_sql = if alias_indexed {
            ALIAS_EXACT_SQL
        } else {
            ALIAS_EXACT_FALLBACK_SQL
        };
        let mut stmt = conn.prepare(alias_sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, text], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, path, _title, alias) = row.map_err(|e| e.to_string())?;
            if let Some(index) = seen.get(&id).copied() {
                // Title display wins when the note matches both ways; keep the
                // entry deterministic.
                let _ = index;
            } else {
                seen.insert(id.clone(), out.len());
                out.push((id, path, alias, true));
            }
        }
    }
    out.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(out)
}

fn resolve_candidate(
    conn: &Connection,
    vault_id: &str,
    text: &str,
    current_id: Option<&str>,
    current_path_key: Option<&str>,
    alias_indexed: bool,
    cache: &mut HashMap<String, Option<ResolvedCandidate>>,
) -> Result<Option<ResolvedCandidate>, String> {
    let key = ascii_lower(text);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit.clone());
    }
    let mut rows = notes_matching_text(conn, vault_id, text, alias_indexed)?;
    rows.retain(|(id, path, _, _)| {
        let same_current = current_id.is_some_and(|cid| cid == id)
            || current_path_key.is_some_and(|key| {
                crate::path_util::compare_key(path) == key
            });
        !same_current
    });
    let resolved = if rows.is_empty() {
        None
    } else {
        let ambiguous = rows.len() > 1;
        // Prefer a title-display match over an alias display, then path order.
        rows.sort_by(|a, b| {
            a.3.cmp(&b.3)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        let (id, path, title, _) = rows[0].clone();
        Some(ResolvedCandidate {
            target_note_id: id,
            target_path: path,
            target_title: title,
            ambiguous,
        })
    };
    cache.insert(key, resolved.clone());
    Ok(resolved)
}

fn truncate_probe(content: &str, start: usize) -> &str {
    let remaining = content.len().saturating_sub(start);
    let mut end = start + remaining.min(PROBE_BYTES);
    while end > start && !content.is_char_boundary(end) {
        end -= 1;
    }
    &content[start..end]
}

fn next_ignored_start(ranges: &[TextRange], pos: usize) -> Option<usize> {
    // Ranges are merged and sorted; find the first range ending after `pos`.
    let index = ranges.partition_point(|range| range.end <= pos);
    ranges.get(index).map(|range| range.start)
}

fn scan_mentions_bytes(
    conn: &Connection,
    vault_id: &str,
    note_path: &str,
    content: &str,
    limit: usize,
    skip_ambiguous: bool,
) -> Result<Vec<NoteMention>, String> {
    let current_key = crate::path_util::compare_key(note_path);
    let current_id: Option<String> = conn
        .query_row(NOTE_BY_PATH_SQL, params![vault_id, note_path], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .or_else(|| {
            conn.query_row(NOTE_BY_ID_SQL, params![vault_id, note_path], |r| r.get(0))
                .optional()
                .ok()
                .flatten()
        });
    let ignored = merge_ranges(extract_ignored_ranges(content));
    let alias_indexed = alias_index_available(conn);
    let mut cache: HashMap<String, Option<ResolvedCandidate>> = HashMap::new();
    let mut raw: Vec<NoteMention> = Vec::new();
    let mut pos = 0usize;
    while pos < content.len() {
        if raw.len() >= limit {
            break;
        }
        // Skip ignored ranges entirely: no match may start inside one.
        if let Some(range_start) = next_ignored_start(&ignored, pos) {
            if range_start <= pos {
                let index = ignored.partition_point(|range| range.end <= pos);
                if let Some(range) = ignored.get(index) {
                    if pos >= range.start && pos < range.end {
                        pos = range.end;
                        continue;
                    }
                }
            }
        }
        let Some(ch) = content[pos..].chars().next() else {
            break;
        };
        let next_pos = pos + ch.len_utf8();
        // Word start: only positions whose preceding byte is not a word char
        // can pass the boundary check.
        let boundary_start = pos == 0 || !is_word_char_byte(content.as_bytes()[pos - 1]);
        if !boundary_start {
            pos = next_pos;
            continue;
        }
        let probe = truncate_probe(content, pos);
        let title_hit = find_prefix_candidate(conn, vault_id, probe, false, alias_indexed)?;
        let alias_hit = find_prefix_candidate(conn, vault_id, probe, true, alias_indexed)?;
        let chosen = match (title_hit, alias_hit) {
            (Some(t), Some(a)) => {
                if a.text.len() > t.text.len() {
                    Some(a)
                } else {
                    Some(t)
                }
            }
            (Some(t), None) => Some(t),
            (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let Some(candidate) = chosen else {
            pos = next_pos;
            continue;
        };
        let end = pos + candidate.text.len();
        if end > content.len() || !content.is_char_boundary(end) {
            pos = next_pos;
            continue;
        }
        // The matched text is the slice from the content (surface form).
        if !ascii_prefix_of(&candidate.text, &content[pos..end]) {
            pos = next_pos;
            continue;
        }
        let matched_text = content[pos..end].to_string();
        let start = pos;
        // Matches are consumed even when rejected, mirroring Aho-Corasick's
        // non-overlapping find_iter.
        pos = end;
        if start > 0 && content.as_bytes()[start - 1] == b'@' {
            continue;
        }
        if overlaps_ignored(&ignored, start, end) {
            continue;
        }
        if !is_word_boundary(content, start, end) {
            continue;
        }
        let Some(resolved) = resolve_candidate(
            conn,
            vault_id,
            &candidate.text,
            current_id.as_deref(),
            Some(&current_key),
            alias_indexed,
            &mut cache,
        )?
        else {
            continue;
        };
        if skip_ambiguous && resolved.ambiguous {
            continue;
        }
        raw.push(NoteMention {
            target_note_id: resolved.target_note_id,
            target_title: resolved.target_title,
            matched_text,
            start,
            end,
            ambiguous: resolved.ambiguous,
        });
        let _ = &candidate.path;
        let _ = &candidate.id;
        let _ = &candidate.title;
    }
    Ok(raw)
}

fn is_word_char_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn convert_note_mentions_to_utf16(content: &str, mentions: &mut [NoteMention]) {
    if mentions.is_empty() {
        return;
    }
    let mut links: Vec<LinkMention> = mentions
        .iter()
        .map(|mention| LinkMention {
            target_note_id: mention.target_note_id.clone(),
            matched_text: mention.matched_text.clone(),
            start: mention.start,
            end: mention.end,
        })
        .collect();
    convert_mentions_to_utf16(content, &mut links);
    for (mention, converted) in mentions.iter_mut().zip(links.into_iter()) {
        mention.start = converted.start;
        mention.end = converted.end;
    }
}

fn normalize_note_path_in_vault(scope: &crate::knowledge::Scope, raw: &str) -> Result<(String, String), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("INVALID_INPUT: notePath is required".into());
    }
    if raw.contains('\0') {
        return Err("INVALID_INPUT: notePath contains an invalid character".into());
    }
    let normalized_slashes = raw.replace('\\', "/");
    if normalized_slashes.split('/').any(|part| part == "..") {
        return Err("INVALID_INPUT: notePath must not contain '..'".into());
    }
    let looks_absolute = std::path::Path::new(raw).is_absolute()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || crate::path_util::is_windows_absolute(raw);
    if looks_absolute {
        let stripped = crate::path_util::strip_verbatim_str(raw);
        if crate::path_util::relative_to(&scope.root, std::path::Path::new(&stripped)).is_none()
            && crate::path_util::relative_to(&scope.root, std::path::Path::new(raw)).is_none()
        {
            return Err("VAULT_CHANGED: notePath is outside the active vault".into());
        }
        let id = crate::path_util::path_id(std::path::Path::new(&stripped));
        let relative = crate::vault_tree::relative_slashes(&scope.root, std::path::Path::new(&id))
            .ok_or_else(|| "VAULT_CHANGED: notePath is outside the active vault".to_string())?;
        Ok((id, relative))
    } else {
        let relative = normalized_slashes.trim_matches('/').to_string();
        let abs = crate::path_util::path_id(
            &scope
                .root
                .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)),
        );
        if crate::path_util::relative_to(&scope.root, std::path::Path::new(&abs)).is_none() {
            return Err("VAULT_CHANGED: notePath is outside the active vault".into());
        }
        Ok((abs, relative))
    }
}

/// Scans a note body for unlinked mentions (byte offsets, contract shape with
/// stable knowledge-note ids). Used by tests and the command wrapper.
pub(crate) fn scan_mentions(
    conn: &Connection,
    vault_id: &str,
    note_path: &str,
    content: &str,
    limit: usize,
) -> Result<Vec<NoteMention>, String> {
    let limit = limit.clamp(1, 5000);
    let mut mentions = scan_mentions_bytes(conn, vault_id, note_path, content, limit, false)?;
    convert_note_mentions_to_utf16(content, &mut mentions);
    Ok(mentions)
}

/// Unambiguous mention candidates for auto-linking on save. Offsets are UTF-8
/// byte offsets and `target_note_id` is the matched note's stored path, matching
/// `LinkMention`/`backlinks.target_path`.
pub(crate) fn auto_link_candidates(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    content: &str,
) -> Vec<LinkMention> {
    let Ok(mut mentions) = scan_mentions_bytes(
        conn,
        vault_id,
        path,
        content,
        super::auto_linker::MAX_MENTIONS_PER_NOTE,
        true,
    ) else {
        return Vec::new();
    };
    // Resolve the stored path for each unique target id, then emit LinkMention.
    let mut path_cache: HashMap<String, String> = HashMap::new();
    let mut out = Vec::with_capacity(mentions.len());
    for mention in mentions.drain(..) {
        let target_path = if let Some(existing) = path_cache.get(&mention.target_note_id) {
            existing.clone()
        } else {
            let path: Option<String> = conn
                .query_row(NOTE_BY_ID_SQL, params![vault_id, &mention.target_note_id], |r| r.get(1))
                .optional()
                .ok()
                .flatten();
            let path = path.unwrap_or_else(|| mention.target_note_id.clone());
            path_cache.insert(mention.target_note_id.clone(), path.clone());
            path
        };
        out.push(LinkMention {
            target_note_id: target_path,
            matched_text: mention.matched_text,
            start: mention.start,
            end: mention.end,
        });
    }
    out
}

#[tauri::command]
pub async fn scan_note_mentions(
    app: tauri::AppHandle,
    note_path: String,
    content: String,
    limit: Option<usize>,
) -> Result<Vec<NoteMention>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before scanning mentions".to_string())?;
        let (abs_path, _relative) = normalize_note_path_in_vault(&scope, &note_path)?;
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        scan_mentions(
            &conn,
            &scope.vault_id,
            &abs_path,
            &content,
            limit.unwrap_or(500),
        )
        .map_err(|e| {
            if e.starts_with("STORAGE_ERROR:") {
                e
            } else {
                format!("STORAGE_ERROR: {e}")
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------------------
// Incoming mentions (FTS candidates verified with mention boundary rules)
// ---------------------------------------------------------------------------

const FTS_MENTION_CANDIDATES_SQL: &str = "SELECT n.id, n.path, n.title, b.id, b.text, b.start_line, b.end_line
     FROM knowledge_fts f
     JOIN knowledge_notes n ON n.id=f.note_id
     JOIN knowledge_blocks b ON b.id=f.block_id AND b.deleted=0
     WHERE knowledge_fts MATCH ?1 AND n.vault_id=?2 AND n.deleted=0 AND n.id != ?3
     LIMIT ?4";

fn fts_phrase_query(texts: &[String]) -> String {
    let mut clauses: Vec<String> = Vec::new();
    for text in texts {
        let tokens = crate::knowledge::search::sanitize_tokens(text);
        if tokens.is_empty() {
            continue;
        }
        let phrase = tokens
            .iter()
            .map(|token| token.replace('"', "\"\""))
            .collect::<Vec<_>>()
            .join(" ");
        let clause = format!("\"{phrase}\"");
        if !clauses.contains(&clause) {
            clauses.push(clause);
        }
    }
    clauses.join(" OR ")
}

fn block_line_for_offset(block_start_line: i64, text: &str, byte_offset: usize) -> i64 {
    let clamped = byte_offset.min(text.len());
    let newlines = text.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count() as i64;
    block_start_line + newlines
}

fn find_term_occurrences(
    text: &str,
    terms: &[String],
) -> Vec<(usize, usize)> {
    // Terms are matched case-insensitively (ASCII, like the mention scanner)
    // at valid word boundaries, ignoring explicit link/code/url/heading spans.
    let ignored = merge_ranges(extract_ignored_ranges(text));
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let ch = text[pos..].chars().next().unwrap();
        let next = pos + ch.len_utf8();
        let boundary_start = pos == 0 || !is_word_char_byte(text.as_bytes()[pos - 1]);
        if !boundary_start {
            pos = next;
            continue;
        }
        let probe = truncate_probe(text, pos);
        // Longest term prefix at this position.
        let mut best: Option<usize> = None;
        for term in terms {
            if term.is_empty() {
                continue;
            }
            if ascii_prefix_of(term, probe)
                && best.is_none_or(|length| term.len() > length)
            {
                best = Some(term.len());
            }
        }
        let Some(length) = best else {
            pos = next;
            continue;
        };
        let end = pos + length;
        if end > text.len() || !text.is_char_boundary(end) {
            pos = next;
            continue;
        }
        pos = end;
        let start = end - length;
        if start > 0 && text.as_bytes()[start - 1] == b'@' {
            continue;
        }
        if overlaps_ignored(&ignored, start, end) {
            continue;
        }
        if !is_word_boundary(text, start, end) {
            continue;
        }
        found.push((start, end));
    }
    found
}

fn explicit_link_sources(
    conn: &Connection,
    vault_id: &str,
    target_id: &str,
    target_path: &str,
    target_title: &str,
    aliases: &[String],
) -> Result<std::collections::HashSet<String>, String> {
    let mut out = std::collections::HashSet::new();
    // 1. Fast path: resolved graph cache (when populated).
    let has_resolved = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='resolved_graph_edges')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if has_resolved {
        let mut stmt = conn
            .prepare("SELECT DISTINCT source FROM resolved_graph_edges WHERE target=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([target_path], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            if let Ok(source) = row {
                out.insert(source);
            }
        }
    }
    // 2. Verify candidate edges via knowledge_edge_targets/target refs.
    let sources = crate::resolver::explicit_sources_for_target(
        conn,
        vault_id,
        target_id,
        target_path,
        target_title,
        aliases,
    )?;
    for source in sources {
        out.insert(source);
    }
    Ok(out)
}

#[tauri::command]
pub async fn get_incoming_mentions(
    app: tauri::AppHandle,
    note_path: String,
    limit: Option<usize>,
) -> Result<IncomingMentionsPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading mentions".to_string())?;
        let (abs_path, _relative) = normalize_note_path_in_vault(&scope, &note_path)?;
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let limit = limit.unwrap_or(500).clamp(1, 5000);
        incoming_mentions(&conn, &scope, &abs_path, limit)
            .map_err(|e| {
                if e.starts_with("STORAGE_ERROR:") {
                    e
                } else {
                    format!("STORAGE_ERROR: {e}")
                }
            })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn incoming_mentions(
    conn: &Connection,
    scope: &crate::knowledge::Scope,
    note_path: &str,
    limit: usize,
) -> Result<IncomingMentionsPage, String> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT id, title, path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND (path=?2 OR id=?2) LIMIT 1",
            params![scope.vault_id, note_path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((target_id, target_title, target_path)) = row else {
        return Err("INVALID_INPUT: notePath is not an indexed note in the active vault".into());
    };
    let mut terms: Vec<String> = Vec::new();
    let title = target_title.trim().to_string();
    if !title.is_empty() {
        terms.push(title.clone());
    }
    let has_aliases = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='aliases')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    let mut aliases: Vec<String> = Vec::new();
    if has_aliases {
        let mut stmt = conn
            .prepare(
                "SELECT alias FROM aliases
                 WHERE (note_id=?1 OR note_id=?2) AND alias IS NOT NULL AND trim(alias)!=''
                 ORDER BY alias COLLATE NOCASE",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![target_path, target_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for alias in rows.flatten() {
            if aliases.len() >= 16 {
                break;
            }
            aliases.push(alias.clone());
            if terms.len() < 24 {
                terms.push(alias);
            }
        }
    }
    let query = fts_phrase_query(&terms);
    if query.is_empty() {
        return Ok(IncomingMentionsPage {
            items: Vec::new(),
            truncated: false,
        });
    }
    let explicit = explicit_link_sources(
        conn,
        &scope.vault_id,
        &target_id,
        &target_path,
        &title,
        &aliases,
    )?;
    let candidate_cap = limit.saturating_mul(4).max(500).min(5000) as i64;
    let mut items: Vec<IncomingMention> = Vec::new();
    let mut stmt = conn.prepare(FTS_MENTION_CANDIDATES_SQL).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            params![&query, &scope.vault_id, &target_id, candidate_cap],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (source_id, source_path, source_title, _block_id, text, start_line, end_line) =
            row.map_err(|e| e.to_string())?;
        if source_id == target_id || source_path == target_path {
            continue;
        }
        if explicit.contains(&source_path) {
            continue;
        }
        let _ = end_line;
        for (start, end) in find_term_occurrences(&text, &terms) {
            let matched_text = text[start..end].to_string();
            let start_line = block_line_for_offset(start_line, &text, start);
            let end_line = block_line_for_offset(start_line, &text, end.saturating_sub(1));
            items.push(IncomingMention {
                source_path: source_path.clone(),
                source_title: source_title.clone(),
                start_line,
                end_line: end_line.max(start_line),
                matched_text,
            });
        }
    }
    items.sort_by(|a, b| {
        a.source_path
            .cmp(&b.source_path)
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.end_line.cmp(&b.end_line))
            .then_with(|| a.matched_text.cmp(&b.matched_text))
    });
    let truncated = items.len() > limit;
    items.truncate(limit);
    Ok(IncomingMentionsPage { items, truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge;

    fn setup() -> (tempfile::TempDir, Connection, String, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = crate::db::Database::open(":memory:").unwrap();
        let vault_id = knowledge::vault(&database.conn, &root).unwrap();
        (dir, database.conn, vault_id, root)
    }

    fn add_note(
        conn: &Connection,
        vault_id: &str,
        root: &std::path::Path,
        rel: &str,
        content: &str,
        aliases: &[&str],
    ) -> String {
        let abs = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&abs, content).unwrap();
        let abs_id = crate::path_util::path_id(&abs);
        let title = std::path::Path::new(rel)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let aliases: Vec<String> = aliases.iter().map(|a| a.to_string()).collect();
        crate::db::upsert_note_with_stat(
            conn,
            &abs_id,
            &title,
            &abs_id,
            &aliases,
            None,
            None,
            Some(&crate::vault_tree::parent_rel_of(rel)),
        )
        .unwrap();
        let (id, _) = knowledge::sync(conn, vault_id, &abs_id, content).unwrap();
        id
    }

    #[test]
    fn mention_seek_queries_use_index_seeks_not_scans() {
        let (_dir, conn, _vault, _root) = setup();
        let explain = |sql: &str, p: &[&str]| -> String {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let bound: Vec<&dyn rusqlite::ToSql> =
                p.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
            stmt.query_map(bound.as_slice(), |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let cases: [(&str, &str, &[&str], &str); 6] = [
            ("title seek <=", TITLE_SEEK_LE_SQL, &["v", "A"], "idx_knowledge_notes_vault_title_nocase"),
            ("title seek <", TITLE_SEEK_LT_SQL, &["v", "A"], "idx_knowledge_notes_vault_title_nocase"),
            ("alias seek <=", ALIAS_SEEK_LE_SQL, &["v", "A"], "idx_aliases_alias_nocase"),
            ("alias seek <", ALIAS_SEEK_LT_SQL, &["v", "A"], "idx_aliases_alias_nocase"),
            ("title exact", TITLE_EXACT_SQL, &["v", "A"], "idx_knowledge_notes_vault_title_nocase"),
            ("alias exact", ALIAS_EXACT_SQL, &["v", "A"], "idx_aliases_alias_nocase"),
        ];
        for (label, sql, p, index) in cases {
            let plan = explain(sql, p);
            assert!(plan.to_uppercase().contains("SEARCH"), "{label}: {plan}");
            assert!(plan.contains(index), "{label} should use {index}: {plan}");
            assert!(!plan.to_uppercase().contains("SCAN KNOWLEDGE_NOTES"), "{label}: {plan}");
            assert!(!plan.to_uppercase().contains("SCAN ALIASES"), "{label}: {plan}");
        }
        let fts_plan = explain(FTS_MENTION_CANDIDATES_SQL, &["\"Osmosis\"", "v", "id", "500"]);
        assert!(
            fts_plan.contains("VIRTUAL TABLE") || fts_plan.contains("knowledge_fts"),
            "{fts_plan}"
        );
        assert!(!fts_plan.to_uppercase().contains("SCAN KNOWLEDGE_NOTES"), "{fts_plan}");
        assert!(!fts_plan.to_uppercase().contains("SCAN KNOWLEDGE_BLOCKS"), "{fts_plan}");
    }

    #[test]
    fn scans_long_titles_aliases_punctuation_cjk_emoji_and_utf16() {
        let (_dir, conn, vault, root) = setup();
        let self_id = add_note(
            &conn,
            &vault,
            &root,
            "Source.md",
            "body",
            &[],
        );
        add_note(&conn, &vault, &root, "Osmosis.md", "body", &["Water Movement"]);
        add_note(
            &conn,
            &vault,
            &root,
            "A long title about membranes and water.md",
            "body",
            &[],
        );
        add_note(&conn, &vault, &root, "量子コンピュータ.md", "body", &[]);
        add_note(&conn, &vault, &root, "🚀 Launch plan.md", "body", &[]);
        add_note(&conn, &vault, &root, "C++.md", "body", &[]);

        let content = "🧪 Osmosis and water movement. A long title about membranes and water! 量子コンピュータは量子ビットを使う. 🚀 Launch plan: C++ rocks.";
        let mentions = scan_mentions(
            &conn,
            &vault,
            &crate::path_util::path_id(&root.join("Source.md")),
            content,
            500,
        )
        .unwrap();
        let texts: Vec<&str> = mentions.iter().map(|m| m.matched_text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Osmosis",
                "water movement",
                "A long title about membranes and water",
                "量子コンピュータ",
                "🚀 Launch plan",
                "C++",
            ],
            "{mentions:?}"
        );
        let units: Vec<u16> = content.encode_utf16().collect();
        for mention in &mentions {
            let sliced = String::from_utf16(&units[mention.start..mention.end]).unwrap();
            assert_eq!(sliced, mention.matched_text);
            assert!(!mention.ambiguous);
            assert_ne!(mention.target_note_id, self_id);
        }
        assert_eq!(mentions[1].target_title, "Water Movement");
    }

    #[test]
    fn self_mentions_and_duplicate_titles_are_reported() {
        let (_dir, conn, vault, root) = setup();
        let source = add_note(&conn, &vault, &root, "Osmosis.md", "Osmosis", &[]);
        add_note(&conn, &vault, &root, "A/Shared.md", "One", &[]);
        let shared_b = add_note(&conn, &vault, &root, "B/Shared.md", "Two", &[]);
        let mentions = scan_mentions(
            &conn,
            &vault,
            &crate::path_util::path_id(&root.join("Osmosis.md")),
            "Osmosis and Shared and Shared again",
            500,
        )
        .unwrap();
        assert_eq!(mentions.len(), 2, "{mentions:?}");
        assert!(mentions.iter().all(|m| m.ambiguous));
        let target_path: String = conn
            .query_row(
                "SELECT path FROM knowledge_notes WHERE id=?1",
                [&mentions[0].target_note_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            target_path.replace('\\', "/").ends_with("A/Shared.md"),
            "{target_path}"
        );
        assert_ne!(mentions[0].target_note_id, shared_b);
        assert_ne!(mentions[0].target_note_id, source);
        let candidates = scan_mentions(
            &conn,
            &vault,
            &crate::path_util::path_id(&root.join("Osmosis.md")),
            "Osmosis and Shared",
            500,
        )
        .unwrap();
        assert_eq!(candidates.len(), 1);
    }

    #[test]
    fn auto_link_candidates_skips_ambiguous_and_self() {
        let (_dir, conn, vault, root) = setup();
        let source_path = crate::path_util::path_id(&root.join("Source.md"));
        add_note(&conn, &vault, &root, "Source.md", "body", &[]);
        add_note(&conn, &vault, &root, "Osmosis.md", "body", &[]);
        add_note(&conn, &vault, &root, "A/Shared.md", "body", &[]);
        add_note(&conn, &vault, &root, "B/Shared.md", "body", &[]);
        let candidates = auto_link_candidates(
            &conn,
            &vault,
            &source_path,
            "Source and Shared and Osmosis",
        );
        assert_eq!(candidates.len(), 1, "{candidates:?}");
        assert_eq!(candidates[0].matched_text, "Osmosis");
        assert!(candidates[0].target_note_id.ends_with("Osmosis.md"));
        assert_eq!(candidates[0].start, "Source and Shared and ".len());
    }

    #[test]
    fn two_vaults_with_equal_titles_are_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = crate::db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_a = knowledge::vault(conn, std::path::Path::new("/vault-a")).unwrap();
        let vault_b = knowledge::vault(conn, std::path::Path::new("/vault-b")).unwrap();
        let vault_id = knowledge::vault(conn, &root).unwrap();
        for (vault_id, owner) in [(&vault_a, "a"), (&vault_b, "b")] {
            let path = format!("/{owner}/Shared.md");
            conn.execute(
                "INSERT INTO notes(id,title,path,updated_at) VALUES(?1,'Shared',?1,0)",
                [&path],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,deleted) VALUES(?1,?2,?3,'Shared','',0)",
                params![format!("id-{owner}"), vault_id, &path],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO aliases(alias,note_id) VALUES('Shared','/a/Shared.md')", [])
            .unwrap();
        let mentions = scan_mentions(conn, &vault_a, "/vault-a/Source.md", "Shared", 10).unwrap();
        assert_eq!(mentions.len(), 1);
        assert_eq!(mentions[0].target_note_id, "id-a");
        assert!(!mentions[0].ambiguous, "other vault must not cause ambiguity");
        let _ = vault_id;
    }

    #[test]
    fn parity_with_note_linker_on_generated_vaults() {
        let (_dir, conn, vault, root) = setup();
        let titles = [
            "Osmosis",
            "Cell Membrane",
            "Neural Network",
            "Mitochondria",
            "DNA Replication",
            "quantum mechanics",
            "Café Culture",
            "Endoplasmic Reticulum Network",
        ];
        for (i, title) in titles.iter().enumerate() {
            add_note(
                &conn,
                &vault,
                &root,
                &format!("Notes/{title}.md"),
                "body",
                &[],
            );
            if i == 2 {
                // Alias with a different length to exercise longest-match.
                let abs = crate::path_util::path_id(&root.join("Notes/Neural Network.md"));
                conn.execute(
                    "INSERT INTO aliases(alias,note_id) VALUES('Neural Network Model', ?1)",
                    [&abs],
                )
                .unwrap();
            }
        }
        let content = "Osmosis moves water. The Cell Membrane and Membrane are different. neural network model and NEURAL NETWORK. Mitochondria! DNA Replication, quantum mechanics? Café Culture and CAFÉ culture. Endoplasmic Reticulum Network is long. my_Osmosis ignored. [[Osmosis]] ignored.";
        let dictionary = knowledge::dictionary(&conn, &vault).unwrap();
        let linker = crate::linker::NoteLinker::new(dictionary);
        let expected = linker.find_mentions(content, Some("source"));
        let actual = scan_mentions(&conn, &vault, "/vault/Source.md", content, 500).unwrap();
        let units: Vec<u16> = content.encode_utf16().collect();
        let actual_texts: Vec<String> = actual
            .iter()
            .map(|m| String::from_utf16(&units[m.start..m.end]).unwrap())
            .collect();
        let expected_texts: Vec<String> = expected
            .iter()
            .map(|m| m.matched_text.clone())
            .collect();
        assert_eq!(actual_texts, expected_texts, "surface matches must agree");
        // The parity vault has unique titles, so every target path agrees too.
        let expected_ids: Vec<String> = expected
            .iter()
            .map(|m| m.target_note_id.clone())
            .collect();
        let actual_ids: Vec<String> = actual
            .iter()
            .map(|m| {
                conn.query_row(
                    "SELECT path FROM knowledge_notes WHERE id=?1",
                    [&m.target_note_id],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
            })
            .collect();
        assert_eq!(actual_ids, expected_ids, "target notes must agree");
    }
}

//! Paged vault queries for large-vault UI (notes, folders, topics).
//!
//! These commands keep list/tree rendering bounded: the renderer requests one
//! page at a time using keyset cursors instead of receiving every note in a
//! single JSON payload. All queries are vault-scoped and read only committed
//! index state.

use base64::Engine as _;
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

use super::Scope;

use crate::engine::indexer::IndexedFile;

fn encode_cursor<T: Serialize>(cursor: &T) -> String {
    let json = serde_json::to_vec(cursor).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
}

fn decode_cursor<T: for<'de> Deserialize<'de>>(text: &str) -> Option<T> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct NoteListQuery {
    /// Recursive folder filter (all descendants).
    pub folder: Option<String>,
    /// Direct parent folder filter (exact match; `Some("")` = vault root).
    pub parent_folder: Option<String>,
    pub tag: Option<String>,
    /// `"title"` (default, case-insensitive ascending) or `"updated"` (newest first).
    pub sort: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotePage {
    pub items: Vec<IndexedFile>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TitleCursor {
    title: String,
    id: String,
}

#[derive(Serialize, Deserialize)]
struct UpdatedCursor {
    mtime_ns: i64,
    id: String,
}

pub(crate) fn increment_last_char(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    if let Some(last) = chars.pop() {
        let next = char::from_u32(last as u32 + 1).unwrap_or('\u{10FFFF}');
        chars.push(next);
    }
    chars.into_iter().collect()
}

pub(crate) fn row_to_indexed_file(
    scope: &Scope,
    path: String,
    title: String,
    mtime_ns: i64,
    updated_at_secs: i64,
) -> IndexedFile {
    let path_buf = Path::new(&path);
    let relative_path = crate::path_util::relative_to(&scope.root, path_buf)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = path_buf
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let updated_at = if mtime_ns > 0 {
        (mtime_ns / 1_000_000) as f64
    } else {
        (updated_at_secs * 1000) as f64
    };
    IndexedFile {
        path,
        relative_path,
        name,
        title,
        updated_at,
    }
}

/// Keyset-paginated note list with optional folder/tag filters.
pub fn list_notes(
    conn: &Connection,
    scope: &Scope,
    query: &NoteListQuery,
) -> Result<NotePage, String> {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let sort = query.sort.as_deref().unwrap_or("title");
    let parent_folder = query
        .parent_folder
        .as_deref()
        .map(|f| f.trim().replace('\\', "/").trim_matches('/').to_string());
    let tag_normalized = query
        .tag
        .as_deref()
        .and_then(crate::db::normalize_tag)
        .map(|tag| tag.to_lowercase())
        .filter(|tag| !tag.is_empty());
    if tag_normalized.is_some() && !super::table_exists(conn, "tags") {
        return Ok(NotePage {
            items: Vec::new(),
            next_cursor: None,
        });
    }

    let mut sql = String::from(
        "SELECT n.id, n.path, n.title, n.mtime_ns, n.updated_at
         FROM knowledge_notes n
         WHERE n.vault_id = ? AND n.deleted = 0",
    );
    let mut values: Vec<Value> = vec![Value::Text(scope.vault_id.clone())];

    if let Some(folder) = &parent_folder {
        sql.push_str(" AND n.folder = ?");
        values.push(Value::Text(folder.clone()));
    }

    if let Some(folder) = query
        .folder
        .as_deref()
        .map(|f| f.trim().trim_matches(['/', '\\']))
        .filter(|f| !f.is_empty())
    {
        let relative = folder.replace('/', std::path::MAIN_SEPARATOR_STR);
        let mut prefix = scope.root.join(relative).to_string_lossy().to_string();
        if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
            prefix.push(std::path::MAIN_SEPARATOR);
        }
        let upper = increment_last_char(&prefix);
        sql.push_str(" AND n.path >= ? AND n.path < ?");
        values.push(Value::Text(prefix));
        values.push(Value::Text(upper));
    }

    if let Some(tag) = &tag_normalized {
        sql.push_str(
            " AND EXISTS(SELECT 1 FROM tags t WHERE t.note_id = n.path
               AND lower(trim(ltrim(t.tag_name,'@# '))) = ?)",
        );
        values.push(Value::Text(tag.clone()));
    }

    match sort {
        "updated" => {
            if let Some(cursor_text) = query.cursor.as_deref().filter(|c| !c.is_empty()) {
                let Some(cursor) = decode_cursor::<UpdatedCursor>(cursor_text) else {
                    return Err("INVALID_CURSOR: The page cursor is no longer valid.".into());
                };
                sql.push_str(
                    " AND (n.mtime_ns < ? OR (n.mtime_ns = ? AND n.id > ?))",
                );
                values.push(Value::Integer(cursor.mtime_ns));
                values.push(Value::Integer(cursor.mtime_ns));
                values.push(Value::Text(cursor.id));
            }
            sql.push_str(" ORDER BY n.mtime_ns DESC, n.id ASC LIMIT ?");
        }
        _ => {
            if let Some(cursor_text) = query.cursor.as_deref().filter(|c| !c.is_empty()) {
                let Some(cursor) = decode_cursor::<TitleCursor>(cursor_text) else {
                    return Err("INVALID_CURSOR: The page cursor is no longer valid.".into());
                };
                sql.push_str(
                    " AND (n.title COLLATE NOCASE > ? COLLATE NOCASE
                        OR (n.title COLLATE NOCASE = ? COLLATE NOCASE AND n.id > ?))",
                );
                values.push(Value::Text(cursor.title.clone()));
                values.push(Value::Text(cursor.title));
                values.push(Value::Text(cursor.id));
            }
            sql.push_str(" ORDER BY n.title COLLATE NOCASE ASC, n.id ASC LIMIT ?");
        }
    }
    values.push(Value::Integer((limit + 1) as i64));

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(values.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut fetched = Vec::with_capacity(limit + 1);
    for row in rows {
        fetched.push(row.map_err(|e| e.to_string())?);
    }
    let has_more = fetched.len() > limit;
    fetched.truncate(limit);
    let next_cursor = if has_more {
        fetched.last().map(|(id, _path, title, mtime_ns, _)| {
            if sort == "updated" {
                encode_cursor(&UpdatedCursor {
                    mtime_ns: *mtime_ns,
                    id: id.clone(),
                })
            } else {
                encode_cursor(&TitleCursor {
                    title: title.clone(),
                    id: id.clone(),
                })
            }
        })
    } else {
        None
    };
    let items = fetched
        .into_iter()
        .map(|(_id, path, title, mtime_ns, updated_at)| {
            row_to_indexed_file(scope, path, title, mtime_ns, updated_at)
        })
        .collect();
    Ok(NotePage { items, next_cursor })
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub path: String,
    pub parent: String,
    pub name: String,
    pub note_count: i64,
    pub child_count: i64,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FolderListQuery {
    pub parent: Option<String>,
    /// Optional case-insensitive search across folder path/name (for large-vault
    /// move/import pickers that cannot receive every folder from the renderer).
    pub query: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderPage {
    pub items: Vec<FolderEntry>,
}

/// Lists the direct child folders of `parent` (root when omitted).
pub fn list_folders(
    conn: &Connection,
    scope: &Scope,
    query: &FolderListQuery,
) -> Result<FolderPage, String> {
    let limit = query.limit.unwrap_or(500).clamp(1, 500);
    if let Some(needle) = query
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let pattern = format!("%{}%", needle.to_lowercase());
        let mut stmt = conn
            .prepare(
                "SELECT path, parent, name, note_count, child_count
                 FROM knowledge_folders
                 WHERE vault_id = ?1 AND lower(path) LIKE ?2
                 ORDER BY path COLLATE NOCASE
                 LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![scope.vault_id, pattern, (limit + 1) as i64], |row| {
                Ok(FolderEntry {
                    path: row.get(0)?,
                    parent: row.get(1)?,
                    name: row.get(2)?,
                    note_count: row.get(3)?,
                    child_count: row.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut items = rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        items.truncate(limit);
        return Ok(FolderPage { items });
    }
    let parent = query
        .parent
        .as_deref()
        .unwrap_or("")
        .trim()
        .trim_matches('/')
        .replace('\\', "/");
    let mut stmt = conn
        .prepare(
            "SELECT path, parent, name, note_count, child_count
             FROM knowledge_folders
             WHERE vault_id = ?1 AND parent = ?2
             ORDER BY name COLLATE NOCASE, path
             LIMIT ?3",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![scope.vault_id, parent, (limit + 1) as i64], |row| {
            Ok(FolderEntry {
                path: row.get(0)?,
                parent: row.get(1)?,
                name: row.get(2)?,
                note_count: row.get(3)?,
                child_count: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut items = rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    items.truncate(limit);
    Ok(FolderPage { items })
}

fn normalize_relative_folder(folder: &str) -> String {
    folder
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Ensures a relative folder and all ancestors exist in `knowledge_folders`
/// and recomputes the direct note/child counts for the whole chain. Used by
/// single-note saves/removes so paged folder counts stay fresh without a full
/// index pass.
pub fn refresh_folder_chain(
    conn: &Connection,
    scope: &Scope,
    relative_folder: &str,
) -> Result<(), String> {
    let folder = normalize_relative_folder(relative_folder);
    if folder.is_empty() {
        return Ok(());
    }
    let parts: Vec<&str> = folder.split('/').collect();
    let mut chain: Vec<String> = Vec::with_capacity(parts.len());
    let mut acc = String::new();
    for part in parts {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        chain.push(acc.clone());
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for path in &chain {
        let (parent, name) = match path.rsplit_once('/') {
            Some((parent, name)) => (parent, name),
            None => ("", path.as_str()),
        };
        tx.execute(
            "INSERT INTO knowledge_folders(vault_id, path, parent, name)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(vault_id, path) DO UPDATE SET parent=excluded.parent, name=excluded.name",
            params![scope.vault_id, path, parent, name],
        )
        .map_err(|e| e.to_string())?;
    }
    for path in &chain {
        let direct_count: i64 = tx
            .query_row(
                "SELECT count(*) FROM knowledge_notes
                 WHERE vault_id = ?1 AND deleted = 0 AND folder = ?2",
                params![scope.vault_id, path],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let child_count: i64 = tx
            .query_row(
                "SELECT count(*) FROM knowledge_folders WHERE vault_id=?1 AND parent=?2",
                params![scope.vault_id, path],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE knowledge_folders SET note_count=?3, child_count=?4
             WHERE vault_id=?1 AND path=?2",
            params![scope.vault_id, path, direct_count, child_count],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Refreshes the folder chain containing one note path (no-op for vault-root
/// notes).
pub fn refresh_folders_for_note(
    conn: &Connection,
    scope: &Scope,
    note_path: &Path,
) -> Result<(), String> {
    let Some(relative) = crate::path_util::relative_to(&scope.root, note_path) else {
        return Ok(());
    };
    let Some(parent) = relative.parent() else {
        return Ok(());
    };
    let parent_text = parent.to_string_lossy().replace('\\', "/");
    if parent_text.is_empty() {
        return Ok(());
    }
    refresh_folder_chain(conn, scope, &parent_text)
}

/// Moves materialized folder rows after a folder rename (old/new are
/// vault-relative POSIX paths). Descendant folder rows are re-parented too.
pub fn rename_folder_prefix(
    conn: &Connection,
    vault_id: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<(), String> {
    let old_prefix = normalize_relative_folder(old_prefix);
    let new_prefix = normalize_relative_folder(new_prefix);
    if old_prefix.is_empty() || old_prefix == new_prefix {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let paths: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT path FROM knowledge_folders WHERE vault_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let path = row.map_err(|e| e.to_string())?;
            if path == old_prefix || path.starts_with(&format!("{old_prefix}/")) {
                out.push(path);
            }
        }
        out
    };
    let old_parent = old_prefix
        .rsplit_once('/')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default();
    for path in &paths {
        let suffix = &path[old_prefix.len()..];
        let new_path = format!("{new_prefix}{suffix}");
        let (parent, name) = match new_path.rsplit_once('/') {
            Some((p, n)) => (p.to_string(), n.to_string()),
            None => (String::new(), new_path.clone()),
        };
        tx.execute(
            "UPDATE knowledge_folders SET path=?3, parent=?4, name=?5
             WHERE vault_id=?1 AND path=?2",
            params![vault_id, path, new_path, parent, name],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    let _ = old_parent;
    Ok(())
}

/// Removes materialized folder rows for a deleted folder subtree.
pub fn remove_folder_prefix(
    conn: &Connection,
    vault_id: &str,
    folder: &str,
) -> Result<(), String> {
    let folder = normalize_relative_folder(folder);
    if folder.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let paths: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT path FROM knowledge_folders WHERE vault_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let path = row.map_err(|e| e.to_string())?;
            if path == folder || path.starts_with(&format!("{folder}/")) {
                out.push(path);
            }
        }
        out
    };
    for path in paths {
        tx.execute(
            "DELETE FROM knowledge_folders WHERE vault_id=?1 AND path=?2",
            params![vault_id, path],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// Rebuilds the materialized folder tree for one vault after an index scan.
/// `folders` are sorted POSIX-style relative paths; `direct_counts` maps each
/// folder path to its direct note count.
pub fn replace_folders(
    conn: &Connection,
    vault_id: &str,
    folders: &[String],
    direct_counts: &HashMap<String, i64>,
) -> Result<(), String> {
    let mut child_counts: HashMap<&str, i64> = HashMap::new();
    for path in folders {
        let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        *child_counts.entry(parent).or_insert(0) += 1;
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM knowledge_folders WHERE vault_id = ?1", [vault_id])
        .map_err(|e| e.to_string())?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO knowledge_folders(vault_id, path, parent, name, note_count, child_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .map_err(|e| e.to_string())?;
        for path in folders {
            let (parent, name) = match path.rsplit_once('/') {
                Some((parent, name)) => (parent, name),
                None => ("", path.as_str()),
            };
            stmt.execute(params![
                vault_id,
                path,
                parent,
                name,
                direct_counts.get(path).copied().unwrap_or(0),
                child_counts.get(path.as_str()).copied().unwrap_or(0),
            ])
            .map_err(|e| e.to_string())?;
        }
    }
    // Drop pins for folders that disappeared from the rebuilt tree.
    if super::table_exists(&tx, "knowledge_pins") {
        tx.execute(
            "DELETE FROM knowledge_pins WHERE vault_id=?1 AND kind='folder'
               AND path NOT IN (SELECT path FROM knowledge_folders WHERE vault_id=?1)",
            [vault_id],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Distinct normalized topic keys currently stored for a tag owner (`tags.note_id`,
/// which in production is the note path).
pub(crate) fn topic_keys_for_owner(conn: &Connection, owner: &str) -> Vec<String> {
    if !super::table_exists(conn, "tags") {
        return Vec::new();
    }
    let mut stmt = match conn.prepare(
        "SELECT DISTINCT lower(trim(ltrim(tag_name,'@# ')))
         FROM tags
         WHERE note_id = ?1 AND length(trim(ltrim(tag_name,'@# '))) > 0
         ORDER BY 1",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return Vec::new(),
    };
    let rows = match stmt.query_map([owner], |r| r.get::<_, String>(0)) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };
    rows.filter_map(Result::ok).collect()
}

fn note_identity_for_topics(conn: &Connection, owner: &str) -> Option<(String, String)> {
    conn.query_row(
        "SELECT id, vault_id FROM knowledge_notes
         WHERE (path = ?1 OR id = ?1) AND deleted = 0 LIMIT 1",
        [owner],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

fn adjust_topic_count(conn: &Connection, vault_id: &str, tag: &str, delta: i64) -> Result<(), String> {
    if delta > 0 {
        conn.execute(
            "INSERT INTO knowledge_topics(vault_id, tag, note_count) VALUES (?1, ?2, ?3)
             ON CONFLICT(vault_id, tag) DO UPDATE SET note_count = note_count + excluded.note_count",
            params![vault_id, tag, delta],
        )
        .map_err(|e| e.to_string())?;
    } else {
        conn.execute(
            "UPDATE knowledge_topics SET note_count = note_count + ?3
             WHERE vault_id = ?1 AND tag = ?2",
            params![vault_id, tag, delta],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM knowledge_topics WHERE vault_id = ?1 AND tag = ?2 AND note_count <= 0",
            params![vault_id, tag],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Updates materialized topic counts after a note's tag set changed from
/// `old_keys` to `new_keys` (normalized, distinct). No-op for legacy-only rows.
pub(crate) fn sync_topic_contribution(
    conn: &Connection,
    owner: &str,
    old_keys: &[String],
    new_keys: &[String],
) -> Result<(), String> {
    if !super::table_exists(conn, "knowledge_topics") {
        return Ok(());
    }
    let Some((_id, vault_id)) = note_identity_for_topics(conn, owner) else {
        return Ok(());
    };
    let old: std::collections::HashSet<&str> = old_keys.iter().map(String::as_str).collect();
    let new: std::collections::HashSet<&str> = new_keys.iter().map(String::as_str).collect();
    for key in old.difference(&new) {
        adjust_topic_count(conn, &vault_id, key, -1)?;
    }
    for key in new.difference(&old) {
        adjust_topic_count(conn, &vault_id, key, 1)?;
    }
    Ok(())
}

/// Decrements topic counts when a live note is soft-deleted.
pub(crate) fn remove_note_topics(conn: &Connection, note_path: &str) -> Result<(), String> {
    if !super::table_exists(conn, "knowledge_topics") {
        return Ok(());
    }
    let Some((_id, vault_id)) = note_identity_for_topics(conn, note_path) else {
        return Ok(());
    };
    for key in topic_keys_for_owner(conn, note_path) {
        adjust_topic_count(conn, &vault_id, &key, -1)?;
    }
    Ok(())
}

/// Re-increments topic counts when a soft-deleted note becomes live again.
pub(crate) fn restore_note_topics(conn: &Connection, note_path: &str) -> Result<(), String> {
    if !super::table_exists(conn, "knowledge_topics") {
        return Ok(());
    }
    let Some((_id, vault_id)) = note_identity_for_topics(conn, note_path) else {
        return Ok(());
    };
    for key in topic_keys_for_owner(conn, note_path) {
        adjust_topic_count(conn, &vault_id, &key, 1)?;
    }
    Ok(())
}

/// Rebuilds `knowledge_topics` for one vault from `tags` (maintenance/migration).
pub fn rebuild_topics(conn: &Connection, vault_id: &str) -> Result<(), String> {
    if !super::table_exists(conn, "knowledge_topics") || !super::table_exists(conn, "tags") {
        return Ok(());
    }
    conn.execute("DELETE FROM knowledge_topics WHERE vault_id=?1", [vault_id])
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO knowledge_topics(vault_id, tag, note_count)
         SELECT n.vault_id,
                lower(trim(ltrim(t.tag_name,'@# '))) AS tag_key,
                COUNT(DISTINCT n.id)
         FROM tags t JOIN knowledge_notes n ON n.path = t.note_id
         WHERE n.vault_id = ?1 AND n.deleted = 0
           AND length(trim(ltrim(t.tag_name,'@# '))) > 0
         GROUP BY tag_key",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TopicSummary {
    pub tag: String,
    pub count: i64,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TopicListQuery {
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicPage {
    pub items: Vec<TopicSummary>,
    pub next_cursor: Option<String>,
}

fn lookup_note_row(
    conn: &Connection,
    vault_id: &str,
    where_clause: &str,
    params: &[Value],
) -> Option<(String, String, i64, i64)> {
    let sql = format!(
        "SELECT path, title, mtime_ns, updated_at FROM knowledge_notes
         WHERE vault_id = ? AND deleted = 0 AND {where_clause}
         ORDER BY id LIMIT 1"
    );
    let mut values: Vec<Value> = vec![Value::Text(vault_id.to_string())];
    values.extend_from_slice(params);
    conn.query_row(
        &sql,
        rusqlite::params_from_iter(values.iter()),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .ok()
}

/// Resolves note references (absolute path, vault-relative path, title, or
/// alias, with optional `.md` suffix) to their metadata rows. Used by the
/// large-vault frontend instead of an in-memory all-notes array.
pub fn resolve_notes(
    conn: &Connection,
    scope: &Scope,
    refs: &[String],
) -> Result<Vec<IndexedFile>, String> {
    let mut out: Vec<IndexedFile> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in refs {
        let reference = raw.trim();
        if reference.is_empty() {
            continue;
        }
        let mut found: Option<(String, String, i64, i64)> = None;

        // 1. Exact absolute path or vault-relative path (with or without .md).
        let normalized_ref = reference.replace('\\', "/");
        let root_text = scope.root.to_string_lossy().replace('\\', "/");
        let relative_candidates: Vec<String> = {
            let mut list = vec![normalized_ref.clone()];
            if !normalized_ref.ends_with(".md") && !normalized_ref.ends_with(".markdown") {
                list.push(format!("{normalized_ref}.md"));
            }
            list
        };
        for candidate in &relative_candidates {
            // Absolute path match first.
            let abs = if candidate.starts_with('/') && root_text.starts_with('/') {
                Some(candidate.clone())
            } else if candidate.starts_with(&root_text) {
                Some(candidate.clone())
            } else {
                let rel = candidate.trim_start_matches('/').replace('/', std::path::MAIN_SEPARATOR_STR);
                Some(scope.root.join(rel).to_string_lossy().to_string())
            };
            if let Some(abs) = abs {
                if let Some(row) = lookup_note_row(
                    conn,
                    &scope.vault_id,
                    "path = ?",
                    &[Value::Text(abs)],
                ) {
                    found = Some(row);
                    break;
                }
            }
        }

        // 2. Title match (case-insensitive; index-backed).
        if found.is_none() {
            let base_title = normalized_ref
                .rsplit('/')
                .next()
                .unwrap_or(&normalized_ref)
                .trim_end_matches(".md")
                .trim_end_matches(".markdown")
                .to_string();
            for candidate in [reference.trim_end_matches(".md"), base_title.as_str()] {
                if let Some(row) = lookup_note_row(
                    conn,
                    &scope.vault_id,
                    "title = ? COLLATE NOCASE",
                    &[Value::Text(candidate.to_string())],
                ) {
                    found = Some(row);
                    break;
                }
            }
        }

        // 3. Alias match.
        if found.is_none() && super::table_exists(conn, "aliases") {
            let alias = normalized_ref
                .trim_end_matches(".md")
                .trim_end_matches(".markdown");
            if let Ok(mut stmt) = conn.prepare(
                "SELECT path FROM aliases a
                 JOIN knowledge_notes n ON n.path = a.note_id
                 WHERE n.vault_id = ?1 AND n.deleted = 0 AND a.alias = ?2 COLLATE NOCASE
                 LIMIT 1",
            ) {
                if let Ok(path) = stmt.query_row(params![scope.vault_id, alias], |r| {
                    r.get::<_, String>(0)
                }) {
                    found = lookup_note_row(
                        conn,
                        &scope.vault_id,
                        "path = ?",
                        &[Value::Text(path)],
                    );
                }
            }
        }

        if let Some((path, title, mtime_ns, updated_at)) = found {
            if seen.insert(path.clone()) {
                out.push(row_to_indexed_file(scope, path, title, mtime_ns, updated_at));
            }
        }
    }
    Ok(out)
}

fn folder_range(scope: &Scope, folder: &str) -> Option<(String, String)> {
    let folder = folder.trim().trim_matches(['/', '\\']);
    if folder.is_empty() {
        return None;
    }
    let relative = folder.replace('/', std::path::MAIN_SEPARATOR_STR);
    let mut prefix = scope.root.join(relative).to_string_lossy().to_string();
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    let upper = increment_last_char(&prefix);
    Some((prefix, upper))
}

/// Counts live notes in the vault, or in a folder subtree when one is given.
pub fn count_notes(conn: &Connection, scope: &Scope, folder: Option<&str>) -> Result<i64, String> {
    if let Some((prefix, upper)) = folder.and_then(|f| folder_range(scope, f)) {
        conn.query_row(
            "SELECT count(*) FROM knowledge_notes
             WHERE vault_id=?1 AND deleted=0 AND path >= ?2 AND path < ?3",
            params![scope.vault_id, prefix, upper],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    } else {
        conn.query_row(
            "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
            params![scope.vault_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }
}

#[derive(Serialize, Deserialize)]
struct TopicCursor {
    count: i64,
    tag: String,
}

/// Paged tag/topic aggregates (highest count first, then tag name).
pub fn list_topics(
    conn: &Connection,
    scope: &Scope,
    query: &TopicListQuery,
) -> Result<TopicPage, String> {
    if !super::table_exists(conn, "tags") {
        return Ok(TopicPage {
            items: Vec::new(),
            next_cursor: None,
        });
    }
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let cursor = match query.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(text) => Some(
            decode_cursor::<TopicCursor>(text)
                .ok_or_else(|| "INVALID_CURSOR: The topic cursor is no longer valid.".to_string())?,
        ),
        None => None,
    };

    // Prefer materialized topic counts (maintained incrementally by tag syncs)
    // and fall back to the live aggregate only when the materialized table is
    // empty while tags exist (e.g. direct legacy inserts in tests).
    let materialized = if super::table_exists(conn, "knowledge_topics") {
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_topics WHERE vault_id=?1",
                [&scope.vault_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        count > 0
    } else {
        false
    };
    let (mut sql, mut values): (String, Vec<Value>) = if materialized {
        (
            String::from(
                "SELECT tag, note_count FROM knowledge_topics
                 WHERE vault_id = ? AND note_count > 0",
            ),
            vec![Value::Text(scope.vault_id.clone())],
        )
    } else {
        (
            String::from(
                "SELECT tag_key, cnt FROM (
                   SELECT lower(trim(ltrim(t.tag_name,'@# '))) AS tag_key,
                          COUNT(DISTINCT n.id) AS cnt
                   FROM tags t
                   JOIN knowledge_notes n ON n.path = t.note_id
                   WHERE n.vault_id = ? AND n.deleted = 0
                     AND length(trim(ltrim(t.tag_name,'@# '))) > 0
                   GROUP BY tag_key
                 )",
            ),
            vec![Value::Text(scope.vault_id.clone())],
        )
    };
    let (count_col, tag_col) = if materialized {
        ("note_count", "tag")
    } else {
        ("cnt", "tag_key")
    };
    if let Some(cursor) = cursor {
        sql.push_str(&format!(
            " WHERE ({count_col} < ? OR ({count_col} = ? AND {tag_col} > ?))"
        ));
        values.push(Value::Integer(cursor.count));
        values.push(Value::Integer(cursor.count));
        values.push(Value::Text(cursor.tag));
    }
    sql.push_str(&format!(
        " ORDER BY {count_col} DESC, {tag_col} ASC LIMIT ?"
    ));
    values.push(Value::Integer((limit + 1) as i64));

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(values.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut fetched = Vec::with_capacity(limit + 1);
    for row in rows {
        fetched.push(row.map_err(|e| e.to_string())?);
    }
    let has_more = fetched.len() > limit;
    fetched.truncate(limit);
    let next_cursor = if has_more {
        fetched.last().map(|(tag_key, count)| {
            encode_cursor(&TopicCursor {
                count: *count,
                tag: tag_key.clone(),
            })
        })
    } else {
        None
    };
    let items = fetched
        .into_iter()
        .map(|(tag, count)| TopicSummary { tag, count })
        .collect();
    Ok(TopicPage { items, next_cursor })
}

/// Bounded on-demand unlinked-mention scan for large vaults. Extracts n-gram
/// candidates from the active note (up to a fixed budget), probes the indexed
/// title/alias lookups in batches, then runs the exact Aho-Corasick linker
/// over only the matched titles. Never loads the whole vault dictionary.
pub fn bounded_scan_mentions(
    conn: &Connection,
    scope: &Scope,
    content: &str,
    note_path: Option<&str>,
) -> Result<Vec<crate::linker::LinkMention>, String> {
    if !index_state_get_large(conn, &scope.vault_id) {
        let dictionary = super::dictionary(conn, &scope.vault_id)?;
        let linker = crate::linker::NoteLinker::new(dictionary);
        let mut mentions = linker.find_mentions(content, note_path);
        crate::linker::auto_linker::convert_mentions_to_utf16(content, &mut mentions);
        return Ok(mentions);
    }
    let mut words: Vec<String> = Vec::new();
    let mut token = String::new();
    for ch in content.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '\'' {
            for lower in ch.to_lowercase() {
                token.push(lower);
            }
        } else if !token.is_empty() {
            let trimmed = token.trim_matches('-').to_string();
            if trimmed.chars().count() > 1 {
                words.push(trimmed);
            }
            token.clear();
        }
    }
    if !token.is_empty() {
        let trimmed = token.trim_matches('-').to_string();
        if trimmed.chars().count() > 1 {
            words.push(trimmed);
        }
    }
    const MAX_GRAMS: usize = 4_000;
    const MAX_WORDS_PER_GRAM: usize = 5;
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    'outer: for i in 0..words.len() {
        let max_n = MAX_WORDS_PER_GRAM.min(words.len() - i);
        for n in 1..=max_n {
            let gram = words[i..i + n].join(" ");
            if seen.insert(gram.clone()) {
                candidates.push(gram);
                if candidates.len() >= MAX_GRAMS {
                    break 'outer;
                }
            }
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let has_aliases = super::table_exists(conn, "aliases");
    let mut matches: Vec<(String, String)> = Vec::new();
    let mut seen_match: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    for chunk in candidates.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let mut values: Vec<Value> = vec![Value::Text(scope.vault_id.clone())];
        values.extend(chunk.iter().cloned().map(Value::Text));
        let sql = format!(
            "SELECT path, title FROM knowledge_notes
             WHERE vault_id = ? AND deleted = 0
               AND title COLLATE NOCASE IN ({placeholders})
             LIMIT 2000"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    if seen_match.insert(row.clone()) {
                        matches.push(row);
                    }
                }
            }
        }
        if has_aliases {
            let mut alias_values: Vec<Value> = vec![Value::Text(scope.vault_id.clone())];
            alias_values.extend(chunk.iter().cloned().map(Value::Text));
            let sql = format!(
                "SELECT n.path, a.alias FROM aliases a
                 JOIN knowledge_notes n ON n.path = a.note_id
                 WHERE n.vault_id = ? AND n.deleted = 0
                   AND a.alias COLLATE NOCASE IN ({placeholders})
                 LIMIT 2000"
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(alias_values.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    for row in rows.flatten() {
                        if seen_match.insert(row.clone()) {
                            matches.push(row);
                        }
                    }
                }
            }
        }
        if matches.len() >= 8_000 {
            break;
        }
    }
    let linker = crate::linker::NoteLinker::new(matches);
    let mut mentions = linker.find_mentions(content, note_path);
    crate::linker::auto_linker::convert_mentions_to_utf16(content, &mut mentions);
    Ok(mentions)
}

fn index_state_get_large(conn: &Connection, vault_id: &str) -> bool {
    super::index_state_get(conn, vault_id, "large_vault").as_deref() == Some("1")
}

/// Bounded graph topic layer: top topics + up to `notes_per_topic` notes each
/// in one backend call (replaces 30 sequential list_notes IPC round-trips).
pub fn graph_topics(
    conn: &Connection,
    scope: &Scope,
    limit_topics: usize,
    notes_per_topic: usize,
) -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let limit_topics = limit_topics.clamp(1, 100);
    let notes_per_topic = notes_per_topic.clamp(1, 100);
    let page = list_topics(
        conn,
        scope,
        &TopicListQuery {
            cursor: None,
            limit: Some(limit_topics),
        },
    )?;
    let mut out = Vec::with_capacity(page.items.len());
    let mut stmt = conn
        .prepare(
            "SELECT n.path, n.title
             FROM tags t JOIN knowledge_notes n ON n.path = t.note_id
             WHERE n.vault_id = ?1 AND n.deleted = 0
               AND lower(trim(ltrim(t.tag_name,'@# '))) = ?2
             LIMIT ?3",
        )
        .map_err(|e| e.to_string())?;
    for item in page.items {
        let notes = stmt
            .query_map(params![scope.vault_id, item.tag, notes_per_topic as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if !notes.is_empty() {
            out.push((item.tag, notes));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn setup() -> (Connection, Scope) {
        let conn = Connection::open_in_memory().unwrap();
        super::super::schema::migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault')",
            [],
        )
        .unwrap();
        let scope = Scope {
            vault_id: "v".to_string(),
            root: std::path::PathBuf::from("/vault"),
            generation: "g".to_string(),
        };
        (conn, scope)
    }

    fn insert_note(conn: &Connection, id: &str, path: &str, title: &str, mtime_ns: i64) {
        let folder = super::super::folder_for_path("/vault", path);
        conn.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,mtime_ns,size_bytes,updated_at,folder)
             VALUES (?1,'v',?2,?3,'h',?4,10,100,?5)",
            params![id, path, title, mtime_ns, folder],
        )
        .unwrap();
    }

    #[test]
    fn list_notes_pages_with_keyset_cursor_and_filters() {
        let (conn, scope) = setup();
        conn.execute_batch("CREATE TABLE tags(note_id TEXT, tag_name TEXT);").unwrap();
        insert_note(&conn, "n1", "/vault/Alpha.md", "Alpha", 300);
        insert_note(&conn, "n2", "/vault/Beta.md", "beta", 100);
        insert_note(&conn, "n3", "/vault/Projects/Gamma.md", "Gamma", 200);
        conn.execute(
            "INSERT INTO tags(note_id,tag_name) VALUES ('/vault/Alpha.md','@science'),('/vault/Projects/Gamma.md','@science')",
            [],
        )
        .unwrap();

        // Page 1 (limit 2) then page 2 via cursor.
        let page1 = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                limit: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        let titles1: Vec<_> = page1.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles1, vec!["Alpha", "beta"]);
        let cursor = page1.next_cursor.expect("page 1 has more");
        let page2 = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                limit: Some(2),
                cursor: Some(cursor),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page2.items.len(), 1);
        assert_eq!(page2.items[0].title, "Gamma");
        assert!(page2.next_cursor.is_none());
        assert_eq!(page2.items[0].relative_path, "Projects/Gamma.md");

        // Folder filter includes descendants of the folder.
        let folder_page = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                folder: Some("Projects".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(folder_page.items.len(), 1);
        assert_eq!(folder_page.items[0].title, "Gamma");

        // Tag filter and updated sort.
        let tag_page = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                tag: Some("@science".into()),
                sort: Some("updated".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let titles: Vec<_> = tag_page.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Gamma"]);

        // Invalid cursor is a stable error, not a silent reset.
        let bad = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                cursor: Some("not-a-cursor".into()),
                ..Default::default()
            },
        );
        let err = bad.err().expect("invalid cursor must fail");
        assert!(err.starts_with("INVALID_CURSOR"));
    }

    #[test]
    fn folder_tree_and_topic_aggregates_paginate() {
        let (conn, scope) = setup();
        conn.execute_batch("CREATE TABLE tags(note_id TEXT, tag_name TEXT);").unwrap();
        insert_note(&conn, "n1", "/vault/Projects/Book/A.md", "A", 1);
        insert_note(&conn, "n2", "/vault/Projects/Book/B.md", "B", 2);
        insert_note(&conn, "n3", "/vault/Projects/C.md", "C", 3);

        let folders = vec![
            "Projects".to_string(),
            "Projects/Book".to_string(),
            "Empty".to_string(),
        ];
        let mut counts = HashMap::new();
        counts.insert("Projects".to_string(), 1);
        counts.insert("Projects/Book".to_string(), 2);
        replace_folders(&conn, &scope.vault_id, &folders, &counts).unwrap();

        let root = list_folders(
            &conn,
            &scope,
            &FolderListQuery { parent: None, ..Default::default() },
        )
        .unwrap();
        let paths: Vec<_> = root.items.iter().map(|f| (f.path.as_str(), f.note_count, f.child_count)).collect();
        assert_eq!(paths, vec![("Empty", 0, 0), ("Projects", 1, 1)]);
        let nested = list_folders(
            &conn,
            &scope,
            &FolderListQuery {
                parent: Some("Projects".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(nested.items.len(), 1);
        assert_eq!(nested.items[0].path, "Projects/Book");
        assert_eq!(nested.items[0].note_count, 2);

        conn.execute_batch(
            "INSERT INTO tags(note_id,tag_name) VALUES
             ('/vault/Projects/Book/A.md','@alpha'),
             ('/vault/Projects/Book/B.md','@Alpha'),
             ('/vault/Projects/C.md','@beta');",
        )
        .unwrap();
        let page1 = list_topics(
            &conn,
            &scope,
            &TopicListQuery {
                limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page1.items, vec![TopicSummary { tag: "alpha".into(), count: 2 }]);
        let page2 = list_topics(
            &conn,
            &scope,
            &TopicListQuery {
                limit: Some(1),
                cursor: page1.next_cursor,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page2.items, vec![TopicSummary { tag: "beta".into(), count: 1 }]);
        assert!(page2.next_cursor.is_none());
    }

    #[test]
    fn resolve_notes_matches_path_relative_title_and_alias() {
        let (conn, scope) = setup();
        conn.execute_batch("CREATE TABLE aliases(alias TEXT NOT NULL, note_id TEXT NOT NULL);")
            .unwrap();
        insert_note(&conn, "n1", "/vault/Projects/Book/A.md", "Alpha", 10);
        insert_note(&conn, "n2", "/vault/Notes/B.md", "Beta", 20);
        conn.execute(
            "INSERT INTO aliases(alias,note_id) VALUES ('The First','/vault/Projects/Book/A.md')",
            [],
        )
        .unwrap();

        let resolved = resolve_notes(
            &conn,
            &scope,
            &[
                "/vault/Projects/Book/A.md".into(),
                "Projects/Book/A".into(),
                "Beta".into(),
                "The First".into(),
                "Missing".into(),
            ],
        )
        .unwrap();
        let titles: Vec<_> = resolved.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Beta"]);
        assert_eq!(
            resolved[0].relative_path.replace('\\', "/"),
            "Projects/Book/A.md"
        );
        assert_eq!(count_notes(&conn, &scope, None).unwrap(), 2);
        assert_eq!(count_notes(&conn, &scope, Some("Projects")).unwrap(), 1);
        assert_eq!(count_notes(&conn, &scope, Some("Projects/Book")).unwrap(), 1);
        assert_eq!(count_notes(&conn, &scope, Some("Notes")).unwrap(), 1);
        assert_eq!(count_notes(&conn, &scope, Some("Missing")).unwrap(), 0);
    }

    #[test]
    fn direct_parent_paging_returns_only_direct_children() {
        let (conn, scope) = setup();
        insert_note(&conn, "n1", "/vault/Root.md", "Root", 1);
        insert_note(&conn, "n2", "/vault/Projects/A.md", "A", 2);
        insert_note(&conn, "n3", "/vault/Projects/Book/B.md", "B", 3);
        let root = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                parent_folder: Some("".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(root.items.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), vec!["Root"]);
        let projects = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                parent_folder: Some("Projects".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(projects.items.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), vec!["A"]);
        let book = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                parent_folder: Some("Projects/Book".into()),
                sort: Some("updated".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(book.items.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), vec!["B"]);
        // Recursive folder filter still returns descendants.
        let subtree = list_notes(
            &conn,
            &scope,
            &NoteListQuery {
                folder: Some("Projects".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(subtree.items.len(), 2);
    }

    #[test]
    fn topic_counts_follow_tag_sync_removal_and_restore() {
        let (conn, scope) = setup();
        conn.execute_batch(
            "CREATE TABLE tags(note_id TEXT NOT NULL, tag_name TEXT NOT NULL, PRIMARY KEY(note_id, tag_name));
             CREATE TABLE aliases(note_id TEXT NOT NULL, alias TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute_batch("CREATE INDEX idx_tags_norm_note ON tags(lower(trim(ltrim(tag_name,'@# '))), note_id);").unwrap();
        insert_note(&conn, "n1", "/vault/A.md", "A", 1);
        insert_note(&conn, "n2", "/vault/B.md", "B", 2);
        crate::db::sync_note_tags(&conn, "/vault/A.md", "---\ntags: [physics]\n---\n@math").unwrap();
        crate::db::sync_note_tags(&conn, "/vault/B.md", "@physics").unwrap();
        let topics = list_topics(&conn, &scope, &TopicListQuery { limit: Some(10), ..Default::default() }).unwrap();
        let counts: HashMap<_, _> = topics.items.iter().map(|t| (t.tag.as_str(), t.count)).collect();
        assert_eq!(counts.get("physics"), Some(&2));
        assert_eq!(counts.get("math"), Some(&1));

        // Retag A: math disappears, physics stays.
        crate::db::sync_note_tags(&conn, "/vault/A.md", "@physics").unwrap();
        let topics = list_topics(&conn, &scope, &TopicListQuery { limit: Some(10), ..Default::default() }).unwrap();
        let counts: HashMap<_, _> = topics.items.iter().map(|t| (t.tag.as_str(), t.count)).collect();
        assert_eq!(counts.get("math"), None);
        assert_eq!(counts.get("physics"), Some(&2));

        // Removing A decrements physics; restoring re-increments.
        super::super::remove(&conn, "/vault/A.md").unwrap();
        assert_eq!(conn.query_row("SELECT note_count FROM knowledge_topics WHERE vault_id='v' AND tag='physics'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        super::super::sync(&conn, &scope.vault_id, "/vault/A.md", "# A\n@physics").unwrap();
        assert_eq!(conn.query_row("SELECT note_count FROM knowledge_topics WHERE vault_id='v' AND tag='physics'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn bounded_mention_scan_finds_titles_and_aliases_without_full_dictionary() {
        let (conn, scope) = setup();
        conn.execute_batch(
            "CREATE TABLE aliases(note_id TEXT NOT NULL, alias TEXT NOT NULL);",
        )
        .unwrap();
        insert_note(&conn, "n1", "/vault/Quantum.md", "Quantum Mechanics", 1);
        conn.execute(
            "INSERT INTO aliases(note_id, alias) VALUES ('/vault/Quantum.md','Wave Function')",
            [],
        )
        .unwrap();
        super::super::index_state_set(&conn, "v", "large_vault", "1").unwrap();
        let found = bounded_scan_mentions(
            &conn,
            &scope,
            "Intro to Quantum Mechanics and the Wave Function.",
            Some("/vault/Other.md"),
        )
        .unwrap();
        let matched: Vec<_> = found.iter().map(|m| m.matched_text.as_str()).collect();
        assert!(matched.contains(&"Quantum Mechanics"), "{matched:?}");
        assert!(matched.contains(&"Wave Function"), "{matched:?}");
        for m in &found {
            let units: Vec<u16> = "Intro to Quantum Mechanics and the Wave Function.".encode_utf16().collect();
            let sliced = String::from_utf16(&units[m.start..m.end]).unwrap();
            assert_eq!(sliced, m.matched_text);
        }
    }

    #[test]
    fn refresh_folder_chain_updates_direct_counts_and_ancestors() {
        let (conn, scope) = setup();
        conn.execute_batch(
            "INSERT INTO knowledge_folders(vault_id,path,parent,name) VALUES ('v','Projects','','Projects');",
        )
        .unwrap();
        insert_note(&conn, "n1", "/vault/Projects/Book/A.md", "A", 1);
        insert_note(&conn, "n2", "/vault/Projects/Book/B.md", "B", 2);
        insert_note(&conn, "n3", "/vault/Projects/C.md", "C", 3);
        refresh_folders_for_note(&conn, &scope, Path::new("/vault/Projects/Book/A.md")).unwrap();
        refresh_folders_for_note(&conn, &scope, Path::new("/vault/Projects/C.md")).unwrap();

        let root = list_folders(&conn, &scope, &FolderListQuery { parent: None, ..Default::default() }).unwrap();
        assert_eq!(root.items.len(), 1);
        assert_eq!(root.items[0].path, "Projects");
        assert_eq!(root.items[0].note_count, 1);
        assert_eq!(root.items[0].child_count, 1);
        let nested = list_folders(
            &conn,
            &scope,
            &FolderListQuery {
                parent: Some("Projects".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(nested.items.len(), 1);
        assert_eq!(nested.items[0].path, "Projects/Book");
        assert_eq!(nested.items[0].note_count, 2);
    }
}

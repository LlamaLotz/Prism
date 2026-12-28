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
    pub folder: Option<String>,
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

fn increment_last_char(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    if let Some(last) = chars.pop() {
        let next = char::from_u32(last as u32 + 1).unwrap_or('\u{10FFFF}');
        chars.push(next);
    }
    chars.into_iter().collect()
}

fn row_to_indexed_file(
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
             ORDER BY name COLLATE NOCASE, path",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![scope.vault_id, parent], |row| {
            Ok(FolderEntry {
                path: row.get(0)?,
                parent: row.get(1)?,
                name: row.get(2)?,
                note_count: row.get(3)?,
                child_count: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let items = rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    Ok(FolderPage { items })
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
    tx.commit().map_err(|e| e.to_string())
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

    let (mut sql, mut values): (String, Vec<Value>) = (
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
    );
    if let Some(cursor) = cursor {
        sql.push_str(" WHERE (cnt < ? OR (cnt = ? AND tag_key > ?))");
        values.push(Value::Integer(cursor.count));
        values.push(Value::Integer(cursor.count));
        values.push(Value::Text(cursor.tag));
    }
    sql.push_str(" ORDER BY cnt DESC, tag_key ASC LIMIT ?");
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
        conn.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,mtime_ns,size_bytes,updated_at)
             VALUES (?1,'v',?2,?3,'h',?4,10,100)",
            params![id, path, title, mtime_ns],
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
            &FolderListQuery { parent: None },
        )
        .unwrap();
        let paths: Vec<_> = root.items.iter().map(|f| (f.path.as_str(), f.note_count, f.child_count)).collect();
        assert_eq!(paths, vec![("Empty", 0, 0), ("Projects", 1, 1)]);
        let nested = list_folders(
            &conn,
            &scope,
            &FolderListQuery {
                parent: Some("Projects".into()),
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
}

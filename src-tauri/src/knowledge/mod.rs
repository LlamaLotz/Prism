//! Vault-scoped service boundary. Path-based IPC remains a compatibility layer.
pub mod agent;
pub mod blocks;
pub mod documents;
pub mod gateway;
pub mod jobs;
pub mod models;
pub mod note_io;
pub mod operations;
pub mod paging;
pub mod pins;
pub mod research;
pub mod retrieval;
pub mod schema;
pub mod search;
pub mod trace;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{Emitter, Manager};

#[derive(Default)]
pub struct KnowledgeRuntime {
    pub active: Mutex<Option<Scope>>,
    pub embeddings: std::sync::Arc<
        Mutex<Option<Result<std::sync::Arc<crate::engine::embeddings::EmbeddingEngine>, String>>>,
    >,
    pub embed_lock: std::sync::Arc<Mutex<()>>,
    pub http: std::sync::OnceLock<reqwest::Client>,
    pub approvals: Mutex<HashMap<String, models::Approval>>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub vault_id: String,
    pub root: PathBuf,
    pub generation: String,
}

pub fn activate(app: &tauri::AppHandle, root: &Path) -> Result<Scope, String> {
    let _mutation = operations::lock()?;
    let root = crate::path_util::resolve_vault_root(root)?;
    let state = app.state::<KnowledgeRuntime>();
    let mut active = state.active.lock().map_err(|_| "Runtime unavailable")?;
    if let Some(s) = active.as_ref().filter(|s| s.root == root) {
        jobs::record_vault_generation(s);
        return Ok(s.clone());
    }
    let conn = crate::db::init_db(app)?;
    let id = vault(&conn, &root)?;
    let scope = Scope {
        vault_id: id,
        root,
        generation: uuid::Uuid::new_v4().to_string(),
    };
    operations::recover(&conn, &scope)?;
    documents::recover_batches(&conn, &scope)?;
    // Tag reconciliation is intentionally not run here: it reads every note
    // file synchronously on activation, which blocks large/network vaults
    // before indexing can even start. Changed notes sync tags during indexing.
    *active = Some(scope.clone());
    drop(active);
    jobs::vault_generation_changed(&scope);
    *state.embeddings.lock().unwrap() = None;
    state.approvals.lock().unwrap().clear();
    Ok(scope)
}
/// Re-synchronizes topic tags for existing vault notes from disk.
///
/// Kept for explicit maintenance/tests; activation no longer runs this
/// full-file scan because large or network vaults would block startup.
pub fn reconcile_tags(conn: &Connection, vault_id: &str) -> Result<usize, String> {
    if !table_exists(conn, "tags") || !table_exists(conn, "notes") {
        return Ok(0);
    }
    let paths: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 ORDER BY path")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
    };
    let mut synced = 0usize;
    for path in paths {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let title = Path::new(&path)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let aliases = crate::note_properties::list(&content, "aliases");
        let _ = crate::db::upsert_note(conn, &path, &title, &path, &aliases);
        if crate::db::sync_note_tags(conn, &path, &content).is_ok() {
            synced += 1;
        }
    }
    conn.execute("DELETE FROM tags WHERE note_id NOT IN (SELECT id FROM notes)", [])
        .map_err(|e| e.to_string())?;
    Ok(synced)
}

pub fn current(app: &tauri::AppHandle) -> Result<Scope, String> {
    app.state::<KnowledgeRuntime>()
        .active
        .lock()
        .map_err(|_| "Runtime unavailable")?
        .clone()
        .ok_or("Open a vault first".into())
}
pub fn vault(conn: &Connection, root: &Path) -> Result<String, String> {
    let root = crate::path_util::path_id(root);
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM knowledge_vaults WHERE root=?1",
            [root.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Ok(id);
    }
    // Older builds stored the verbatim canonical root (`\\?\C:\...` or
    // `\\?\UNC\server\share\...`). Reuse that vault row and rewrite its root to
    // the clean canonical spelling so the vault id (and all vault-scoped data)
    // survives the migration.
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id,root FROM knowledge_vaults")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    if let Some((id, _)) = rows.into_iter().find(|(_, stored)| {
        if crate::path_util::same_root(Path::new(stored), Path::new(&root)) {
            return true;
        }
        // Legacy rows may hold the pre-resolution spelling (e.g. a symlinked
        // parent directory or a mapped drive). Resolve it before deciding this
        // is a different vault so the same folder keeps one vault id.
        crate::path_util::resolve_vault_root(Path::new(stored))
            .map(|resolved| crate::path_util::same_root(&resolved, Path::new(&root)))
            .unwrap_or(false)
    }) {
        conn.execute(
            "UPDATE knowledge_vaults SET root=?1 WHERE id=?2",
            params![root, id],
        )
        .map_err(|e| e.to_string())?;
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO knowledge_vaults(id,root) VALUES (?1,?2)",
        params![id, root],
    )
    .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Whether an optional legacy table exists on this connection. Search and
/// metadata indexing tolerate databases that only carry the knowledge schema.
pub(crate) fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn note_aliases(conn: &Connection, path: &str) -> Vec<String> {
    if !table_exists(conn, "aliases") {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT alias FROM aliases
         WHERE note_id=?1 AND alias IS NOT NULL AND trim(alias)!=''
         ORDER BY alias COLLATE NOCASE",
    ) else {
        return Vec::new();
    };
    let rows = stmt
        .query_map([path], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows
}

fn note_tags(conn: &Connection, path: &str) -> Vec<String> {
    if !table_exists(conn, "tags") {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT tag_name FROM tags
         WHERE note_id=?1 AND tag_name IS NOT NULL AND trim(tag_name)!=''
         ORDER BY tag_name COLLATE NOCASE",
    ) else {
        return Vec::new();
    };
    let rows = stmt
        .query_map([path], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows
}

/// Vault-relative folder segments for a note path (the filename is excluded).
pub(crate) fn folder_segments(root: &str, path: &str) -> Vec<String> {
    let rel = crate::path_util::relative_to(Path::new(root), Path::new(path));
    let Some(rel) = rel else {
        return Vec::new();
    };
    let Some(parent) = rel.parent() else {
        return Vec::new();
    };
    parent
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => {
                let text = value.to_string_lossy().trim().to_string();
                (!text.is_empty()).then_some(text)
            }
            _ => None,
        })
        .collect()
}

/// Direct parent folder of `path` relative to `root`, as a POSIX-style string
/// (`''` for notes at the vault root). This is the canonical `folder` column
/// used by indexed direct-child paging.
pub(crate) fn folder_for_path(root: &str, path: &str) -> String {
    let rel = crate::path_util::relative_to(Path::new(root), Path::new(path));
    let Some(rel) = rel else {
        return String::new();
    };
    let Some(parent) = rel.parent() else {
        return String::new();
    };
    parent
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => {
                let text = value.to_string_lossy().to_string();
                (!text.is_empty()).then_some(text)
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Synthetic FTS metadata body: aliases, normalized tags, vault-relative folder
/// segments, and explicit block anchors (`^anchor`).
fn metadata_text(
    conn: &Connection,
    path: &str,
    root: &str,
    anchors: &[String],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for alias in note_aliases(conn, path) {
        parts.push(alias);
    }
    for tag in note_tags(conn, path) {
        if let Some(clean) = crate::db::normalize_tag(&tag) {
            parts.push(clean);
        }
    }
    parts.extend(folder_segments(root, path));
    for anchor in anchors {
        let anchor = anchor.trim();
        if !anchor.is_empty() {
            parts.push(format!("^{anchor}"));
        }
    }
    parts.join("\n")
}

fn write_meta_row(
    conn: &Connection,
    note_id: &str,
    path: &str,
    title: &str,
    root: &str,
) -> Result<(), String> {
    let anchors: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT anchor FROM knowledge_blocks
                 WHERE note_id=?1 AND deleted=0 AND anchor IS NOT NULL AND trim(anchor)!=''
                 ORDER BY ordinal",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([note_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let text = metadata_text(conn, path, root, &anchors);
    let previous: Option<i64> = conn
        .query_row(
            "SELECT fts_rowid FROM knowledge_note_meta WHERE note_id=?1",
            [note_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(rowid) = previous {
        conn.execute("DELETE FROM knowledge_fts WHERE rowid=?1", [rowid])
            .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM knowledge_note_meta WHERE note_id=?1",
            [note_id],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute(
        "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES ('__meta__',?1,?2,?3)",
        params![note_id, title, text],
    )
    .map_err(|e| e.to_string())?;
    let rowid = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES (?1,?2)
         ON CONFLICT(note_id) DO UPDATE SET fts_rowid=excluded.fts_rowid",
        params![note_id, rowid],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Rebuilds the synthetic `__meta__` FTS row for a note identified by path.
/// No-op when the path is not (or no longer) an active knowledge note.
pub fn refresh_meta_fts(conn: &Connection, path: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT n.id,n.title,n.path,v.root
             FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id
             WHERE n.path=?1 AND n.deleted=0",
            [&path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((note_id, title, note_path, root)) = row else {
        return Ok(());
    };
    write_meta_row(conn, &note_id, &note_path, &title, &root)
}

/// One-time additive upgrade step: materialize `__meta__` rows for notes that
/// predate metadata indexing and re-index their block FTS rows with heading
/// breadcrumbs. Idempotent because mapped notes are skipped.
pub(super) fn backfill_meta_fts(conn: &Connection) -> Result<(), String> {
    struct Missing {
        id: String,
        path: String,
        title: String,
        root: String,
    }
    let missing: Vec<Missing> = {
        let mut stmt = conn
            .prepare(
                "SELECT n.id,n.path,n.title,v.root FROM knowledge_notes n
                 JOIN knowledge_vaults v ON v.id=n.vault_id
                 LEFT JOIN knowledge_note_meta m ON m.note_id=n.id
                 WHERE n.deleted=0 AND m.note_id IS NULL",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Missing {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    title: r.get(2)?,
                    root: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    for note in missing {
        let blocks: Vec<(String, String, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id,text,heading_path FROM knowledge_blocks
                     WHERE note_id=?1 AND deleted=0 ORDER BY ordinal",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([&note.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        // Rebuild block rows so existing notes gain heading->body matching
        // immediately after the upgrade instead of waiting for a resave.
        delete_note_fts(conn, &note.id)?;
        conn.execute(
            "DELETE FROM knowledge_note_meta WHERE note_id=?1",
            [&note.id],
        )
        .map_err(|e| e.to_string())?;
        if blocks.is_empty() {
            conn.execute(
                "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (NULL,?1,?2,'')",
                params![note.id, note.title],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE knowledge_notes SET empty_fts_rowid=?2 WHERE id=?1",
                params![note.id, conn.last_insert_rowid()],
            )
            .map_err(|e| e.to_string())?;
        } else {
            for (block_id, text, heading_path) in &blocks {
                conn.execute(
                    "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (?1,?2,?3,?4)",
                    params![
                        block_id,
                        note.id,
                        note.title,
                        indexed_block_text(heading_path, text)
                    ],
                )
                .map_err(|e| e.to_string())?;
                conn.execute(
                    "UPDATE knowledge_blocks SET fts_rowid=?2 WHERE id=?1",
                    params![block_id, conn.last_insert_rowid()],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        write_meta_row(conn, &note.id, &note.path, &note.title, &note.root)?;
    }
    Ok(())
}
pub fn sync_file(app: &tauri::AppHandle, path: &Path, content: &str) -> Result<(), String> {
    let scope = current(app)?;
    let canonical = crate::path_util::canonical_path(path)?;
    if crate::path_util::relative_to(&scope.root, &canonical).is_none() {
        return Err("Note is outside the active vault".into());
    }
    let conn = crate::db::init_db(app)?;
    // Validate and key through the canonical path (resolves mapped drives and
    // symlinked roots and strips Windows verbatim prefixes), so writes from
    // any alias spelling land on the same note row.
    let canonical_text = canonical.to_string_lossy();
    let (id, changed) = sync(&conn, &scope.vault_id, &canonical_text, content)?;
    // Keep the file-stat columns current so the next incremental scan can skip
    // reading this note. Best-effort: sync already succeeded.
    let _ = record_file_stat(&conn, &canonical);
    if changed {
        emit(app, &conn, &scope.vault_id, "note_changed", &id)?;
    }
    Ok(())
}

/// Nanoseconds since the Unix epoch for a file's modification time (0 when
/// unavailable, which forces the next scan to treat the note as changed).
pub fn file_mtime_ns(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Updates the incremental-scan stat columns for one note from disk.
pub fn record_file_stat(conn: &Connection, path: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
    record_file_stat_values(
        conn,
        &crate::path_util::path_id(path),
        file_mtime_ns(&metadata),
        metadata.len() as i64,
    )
}

/// Updates the incremental-scan stat columns with caller-supplied values (used
/// inside the indexer's batched write transactions).
pub fn record_file_stat_values(
    conn: &Connection,
    path_id: &str,
    mtime_ns: i64,
    size_bytes: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE knowledge_notes SET mtime_ns=?2, size_bytes=?3 WHERE path=?1",
        params![path_id, mtime_ns, size_bytes],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn index_state_get(conn: &Connection, vault_id: &str, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM knowledge_index_state WHERE vault_id=?1 AND key=?2",
        params![vault_id, key],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

pub fn index_state_set(
    conn: &Connection,
    vault_id: &str,
    key: &str,
    value: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO knowledge_index_state(vault_id,key,value) VALUES (?1,?2,?3)
         ON CONFLICT(vault_id,key) DO UPDATE SET value=excluded.value",
        params![vault_id, key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Breadcrumb string (`H1 > H2 > H3`) decoded from a block's stored heading path.
pub(crate) fn heading_breadcrumb(heading_path: &str) -> String {
    let headings: Vec<String> = serde_json::from_str(heading_path).unwrap_or_default();
    headings
        .iter()
        .map(|heading| heading.trim())
        .filter(|heading| !heading.is_empty())
        .collect::<Vec<_>>()
        .join(" > ")
}

/// Text stored in `knowledge_fts` for a content block: its active heading
/// breadcrumb followed by the raw block text, so a heading + body query
/// (`"mitochondria atp"`) matches the body block instantaneously. Display
/// reads still use the raw `knowledge_blocks.text`.
pub(crate) fn indexed_block_text(heading_path: &str, text: &str) -> String {
    let breadcrumb = heading_breadcrumb(heading_path);
    if breadcrumb.is_empty() {
        text.to_string()
    } else {
        format!("{breadcrumb}\n{text}")
    }
}

pub fn sync(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    content: &str,
) -> Result<(String, bool), String> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let result = sync_in_tx(&tx, vault_id, path, content)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(result)
}

/// Applies `sync` inside the caller's write transaction (batch writers reuse
/// one transaction across many notes).
pub(crate) fn sync_in_tx(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    content: &str,
) -> Result<(String, bool), String> {
    sync_in_tx_with_meta(conn, vault_id, path, content, true)
}

/// `sync_in_tx` with an option to defer the metadata FTS refresh when the
/// caller will immediately update tags (which performs the final refresh once
/// with the complete alias+tag state). Used by the indexer batch writer.
pub(crate) fn sync_in_tx_with_meta(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    content: &str,
    refresh_meta: bool,
) -> Result<(String, bool), String> {
    // Every caller uses this as the SQLite identity, so normalize here as the
    // single choke point. This is what stops a save/move from inserting a
    // mixed-separator or `\\?\` row alongside the indexed path.
    let path = crate::path_util::path_id(Path::new(path));
    let path = path.as_str();
    let tx = conn;
    let digest = blocks::hash(content);
    let title = Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let vault_root: Option<String> = tx
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let folder = vault_root
        .as_deref()
        .map(|root| folder_for_path(root, path))
        .unwrap_or_default();
    let existing: Option<(String, String, i64, String, String)> = tx
        .query_row(
            "SELECT id,hash,deleted,title,folder FROM knowledge_notes WHERE path=?1 AND vault_id=?2",
            params![path, vault_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((id, old, deleted, old_title, old_folder)) = &existing {
        if old == &digest && *deleted == 0 && old_title == title.as_ref() {
            let id = id.clone();
            if old_folder != &folder {
                tx.execute(
                    "UPDATE knowledge_notes SET folder=?2 WHERE id=?1",
                    params![id, folder],
                )
                .map_err(|e| e.to_string())?;
            }
            let has_meta: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM knowledge_note_meta WHERE note_id=?1)",
                    [&id],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if !has_meta {
                refresh_meta_fts(&tx, path)?;
            }
            return Ok((id, false));
        }
    }
    let was_deleted = existing.as_ref().is_some_and(|e| e.2 != 0);
    let title_changed = existing
        .as_ref()
        .map_or(true, |e| e.3 != title.as_ref() || e.2 != 0);
    let id = match existing {
        Some((id, _, _, _, _)) => id,
        None => {
            // Only infer a move when exactly one absent file has this exact content.
            let mut stmt = tx
                .prepare("SELECT id,path FROM knowledge_notes WHERE vault_id=?1 AND hash=?2")
                .map_err(|e| e.to_string())?;
            let candidates = stmt
                .query_map(params![vault_id, digest], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            if candidates.len() == 1 && !Path::new(&candidates[0].1).exists() {
                candidates[0].0.clone()
            } else {
                uuid::Uuid::new_v4().to_string()
            }
        }
    };
    tx.execute("INSERT INTO knowledge_notes(id,vault_id,path,title,hash,folder) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET path=excluded.path,title=excluded.title,hash=excluded.hash,folder=excluded.folder,deleted=0,revision=revision+1,updated_at=unixepoch()",params![id,vault_id,path,title,digest,folder]).map_err(|e|e.to_string())?;
    if was_deleted {
        let _ = paging::restore_note_topics(tx, path);
    }
    let mut stmt=tx.prepare("SELECT id,anchor,text,kind,heading_path FROM knowledge_blocks WHERE note_id=?1 AND deleted=0 ORDER BY ordinal").map_err(|e|e.to_string())?;
    let old = stmt
        .query_map([&id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    let parsed = blocks::parse(content);
    let mut matched: Vec<Option<usize>> = vec![None; parsed.len()];
    let mut used = HashSet::new();
    let key = |anchor: &Option<String>, text: &str| match anchor {
        Some(a) => format!("anchor:{a}"),
        None => format!("text:{text}"),
    };
    let mut old_keys: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, b) in old.iter().enumerate() {
        old_keys.entry(key(&b.1, &b.2)).or_default().push(i);
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for b in &parsed {
        *counts.entry(key(&b.anchor, &b.text)).or_default() += 1;
    }
    for (i, b) in parsed.iter().enumerate() {
        let k = key(&b.anchor, &b.text);
        if let Some(candidates) = old_keys.get(&k) {
            if candidates.len() == 1 && counts[&k] == 1 {
                matched[i] = Some(candidates[0]);
                used.insert(candidates[0]);
            }
        }
    }
    // An edited block keeps identity only when two unchanged adjacent blocks bracket
    // exactly one old and new block of the same kind and heading context.
    for i in 1..parsed.len().saturating_sub(1) {
        if matched[i].is_some() || parsed[i].anchor.is_some() {
            continue;
        }
        if let (Some(left), Some(right)) = (matched[i - 1], matched[i + 1]) {
            if right == left + 2
                && !used.contains(&(left + 1))
                && old[left + 1].1.is_none()
                && old[left + 1].3 == parsed[i].kind
                && old[left + 1].4 == serde_json::to_string(&parsed[i].heading_path).unwrap()
            {
                matched[i] = Some(left + 1);
                used.insert(left + 1);
            }
        }
    }
    let removed: Vec<_> = old
        .iter()
        .enumerate()
        .filter(|(i, _)| !used.contains(i))
        .map(|(_, b)| b.0.clone())
        .collect();
    let mut changed = removed.clone();
    for (i, b) in parsed.iter().enumerate() {
        if let Some(j) = matched[i] {
            if title_changed
                || old[j].2 != b.text
                || old[j].3 != b.kind
                || old[j].4 != serde_json::to_string(&b.heading_path).unwrap()
            {
                changed.push(old[j].0.clone());
            }
        }
    }
    let changed_json = serde_json::to_string(&changed).unwrap();
    tx.execute("DELETE FROM knowledge_fts WHERE rowid IN (SELECT fts_rowid FROM knowledge_blocks WHERE note_id=?1 AND id IN (SELECT value FROM json_each(?2)))",params![id,changed_json]).map_err(|e|e.to_string())?;
    tx.execute("DELETE FROM knowledge_fts WHERE rowid=(SELECT empty_fts_rowid FROM knowledge_notes WHERE id=?1)",[&id]).map_err(|e|e.to_string())?;
    tx.execute(
        "UPDATE knowledge_notes SET empty_fts_rowid=NULL WHERE id=?1",
        [&id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("UPDATE knowledge_blocks SET deleted=1,fts_rowid=NULL WHERE note_id=?1 AND id IN (SELECT value FROM json_each(?2))",params![id,serde_json::to_string(&removed).unwrap()]).map_err(|e|e.to_string())?;
    tx.execute("DELETE FROM knowledge_edges WHERE source=?1 AND source_block IN (SELECT value FROM json_each(?2))",params![id,changed_json]).map_err(|e|e.to_string())?;
    tx.execute("DELETE FROM knowledge_chunk_blocks WHERE note_id=?1", [&id])
        .map_err(|e| e.to_string())?;
    for (i, b) in parsed.iter().enumerate() {
        let bid = matched[i]
            .map(|j| old[j].0.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if matched[i].is_some_and(|j| {
            !title_changed
                && old[j].2 == b.text
                && old[j].3 == b.kind
                && old[j].4 == serde_json::to_string(&b.heading_path).unwrap()
        }) {
            tx.execute("UPDATE knowledge_blocks SET ordinal=?2,start_line=?3,end_line=?4 WHERE id=?1 AND (ordinal!=?2 OR start_line!=?3 OR end_line!=?4)",params![bid,i as i64,b.start_line as i64,b.end_line as i64]).map_err(|e|e.to_string())?;
            tx.execute(
                "UPDATE knowledge_edges SET start_line=?2 WHERE source_block=?1 AND start_line!=?2",
                params![bid, b.start_line as i64],
            )
            .map_err(|e| e.to_string())?;
            continue;
        }
        let bh = blocks::hash(&b.text);
        let heading = serde_json::to_string(&b.heading_path).unwrap();
        tx.execute("INSERT INTO knowledge_blocks(id,note_id,anchor,text,kind,heading_path,hash,ordinal,start_line,end_line) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(id) DO UPDATE SET text=excluded.text,kind=excluded.kind,heading_path=excluded.heading_path,hash=excluded.hash,ordinal=excluded.ordinal,start_line=excluded.start_line,end_line=excluded.end_line,deleted=0,updated_at=unixepoch()",params![bid,id,b.anchor,b.text,b.kind,heading,bh,i as i64,b.start_line as i64,b.end_line as i64]).map_err(|e|e.to_string())?;
        if b.kind != "code" {
            for link in blocks::wiki_links(&b.text) {
                let target = if link.target.is_empty() {
                    title.as_ref()
                } else {
                    link.target.as_str()
                };
                tx.execute("INSERT OR IGNORE INTO knowledge_edges(source,source_block,target_ref,target_anchor,start_line) VALUES (?1,?2,?3,?4,?5)",params![id,bid,target,link.anchor,b.start_line as i64]).map_err(|e|e.to_string())?;
            }
        }
        tx.execute(
            "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (?1,?2,?3,?4)",
            params![bid, id, title, indexed_block_text(&heading, &b.text)],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE knowledge_blocks SET fts_rowid=?2 WHERE id=?1",
            params![bid, tx.last_insert_rowid()],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute("UPDATE knowledge_blocks SET source_id=NULL,source_page=NULL,source_bbox=NULL WHERE note_id=?1 AND source_id IS NOT NULL AND EXISTS (SELECT 1 FROM document_block_sources p WHERE p.block_id=knowledge_blocks.id AND p.content_hash!=knowledge_blocks.hash)",[&id]).map_err(|e|e.to_string())?;
    if parsed.is_empty() {
        tx.execute(
            "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (NULL,?1,?2,'')",
            params![id, title],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE knowledge_notes SET empty_fts_rowid=?2 WHERE id=?1",
            params![id, tx.last_insert_rowid()],
        )
        .map_err(|e| e.to_string())?;
    }
    if refresh_meta {
        refresh_meta_fts(&tx, path)?;
    }
    tx.execute(
        "UPDATE knowledge_vaults SET revision=revision+1 WHERE id=?1",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    Ok((id, true))
}
// Record invalidation in the same transaction as a path mutation so snapshots
// cannot observe the new path with an old revision/event sequence.
pub(crate) fn record_path_change(c: &Connection, path: &str, kind: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    c.execute("UPDATE knowledge_vaults SET revision=revision+1 WHERE id IN (SELECT vault_id FROM knowledge_notes WHERE path=?1 AND deleted=0)", [&path]).map_err(|e| e.to_string())?;
    c.execute("INSERT INTO knowledge_events(vault_id,kind,entity_id) SELECT vault_id,?2,id FROM knowledge_notes WHERE path=?1 AND deleted=0", params![path,kind]).map_err(|e|e.to_string())?;
    Ok(())
}
pub fn publish_path_change(
    app: &tauri::AppHandle,
    c: &Connection,
    path: &str,
) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let event = c.query_row("SELECT e.sequence,e.vault_id,e.kind,e.entity_id FROM knowledge_events e JOIN knowledge_notes n ON n.id=e.entity_id WHERE n.path=?1 ORDER BY e.sequence DESC LIMIT 1", [&path], |r| Ok(RuntimeEvent {sequence:r.get(0)?,vault_id:r.get(1)?,kind:r.get(2)?,entity_id:r.get(3)?})).optional().map_err(|e| e.to_string())?;
    if let Some(event) = event {
        app.emit("knowledge-event", event)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub fn move_path(conn: &Connection, old: &str, new: &str) -> Result<(), String> {
    let old = crate::path_util::path_id(Path::new(old));
    let new = crate::path_util::path_id(Path::new(new));
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    record_path_change(&tx, &old, "note_moved")?;
    let vault_root: Option<(String, String)> = tx
        .query_row(
            "SELECT n.vault_id, v.root FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id WHERE n.path=?1",
            [&old],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let new_folder = vault_root
        .as_ref()
        .map(|(_, root)| folder_for_path(root, &new))
        .unwrap_or_default();
    tx.execute(
        "UPDATE knowledge_notes SET path=?1,folder=?2,revision=revision+1,updated_at=unixepoch() WHERE path=?3",
        params![new, new_folder, old],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE tags SET note_id=?1 WHERE note_id=?2",
        params![new, old],
    )
    .map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;
    for table in ["note_history_base", "note_history_deltas", "denied_links"] {
        tx.execute(
            &format!("UPDATE {table} SET note_path=?1 WHERE note_path=?2"),
            params![new, old],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute(
        "UPDATE knowledge_embedding_provenance SET path=?1 WHERE path=?2",
        params![new, old],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    refresh_meta_fts(conn, &new)?;
    Ok(())
}
pub fn remove(conn: &Connection, path: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let path = path.as_str();
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    record_path_change(&tx, path, "note_deleted")?;
    let note: Option<(String, i64)> = tx
        .query_row(
            "SELECT id,deleted FROM knowledge_notes WHERE path=?1",
            [path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((id, 0)) = note.as_ref() {
        delete_note_fts(&tx, id)?;
        tx.execute("DELETE FROM knowledge_note_meta WHERE note_id=?1", [id])
            .map_err(|e| e.to_string())?;
        tx.execute("UPDATE knowledge_blocks SET fts_rowid=NULL WHERE note_id=?1", [id])
            .map_err(|e| e.to_string())?;
        let _ = paging::remove_note_topics(&tx, path);
    }
    tx.execute(
        "UPDATE knowledge_notes SET deleted=1,empty_fts_rowid=NULL,revision=revision+1,updated_at=unixepoch() WHERE path=?1 AND deleted=0",
        [path],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// Deletes every FTS row belonging to one note by its stored rowid columns,
/// avoiding the unindexed `note_id` scan across the whole FTS table.
pub(crate) fn delete_note_fts(conn: &Connection, note_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM knowledge_fts WHERE rowid IN (
           SELECT fts_rowid FROM knowledge_blocks WHERE note_id=?1 AND fts_rowid IS NOT NULL
           UNION SELECT empty_fts_rowid FROM knowledge_notes WHERE id=?1 AND empty_fts_rowid IS NOT NULL
           UNION SELECT fts_rowid FROM knowledge_note_meta WHERE note_id=?1
         )",
        [note_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Removes index rows whose stored path is not the canonical path identity.
///
/// Older builds wrote the same note as `C:\vault\Note.md`, a mixed-separator
/// variant, and/or a Windows verbatim `\\?\C:\vault\Note.md`. SQLite's unique
/// constraint only sees three different strings, so the graph rendered three
/// notes and synthesized a folder chain from the verbatim path. The full index
/// that follows this call recreates the single canonical row from disk.
pub fn reconcile_paths(conn: &Connection, vault_id: &str) -> Result<usize, String> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id,path FROM knowledge_notes WHERE vault_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let stale: Vec<(String, String)> = rows
        .into_iter()
        .filter(|(_, path)| crate::path_util::path_id(Path::new(path)) != *path)
        .collect();
    if stale.is_empty() {
        return Ok(0);
    }

    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;

    for (id, path) in &stale {
        // Knowledge tables keyed by the note UUID and/or path.
        tx.execute(
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1 OR note_id=?2",
            params![id, path],
        )
        .map_err(|e| e.to_string())?;
        delete_note_fts(&tx, id)?;
        tx.execute("DELETE FROM knowledge_note_meta WHERE note_id=?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM knowledge_edges WHERE source=?1 OR target_ref=?2",
            params![id, path],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM knowledge_blocks WHERE note_id=?1", params![id])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM knowledge_embedding_provenance WHERE path=?1",
            params![path],
        )
        .map_err(|e| e.to_string())?;

        // Legacy tables keyed by the same path spelling. Deleting the `notes`
        // row cascades aliases/embeddings/block_embeddings/tags.
        tx.execute("DELETE FROM notes WHERE id=?1 OR path=?1", params![path])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM backlinks WHERE source_path=?1 OR target_path=?1",
            params![path],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM links WHERE source=?1 OR target=?1",
            params![path],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM denied_links WHERE note_path=?1", params![path])
            .map_err(|e| e.to_string())?;
        // Deltas first: note_history_deltas references note_history_base.
        tx.execute(
            "DELETE FROM note_history_deltas WHERE note_path=?1",
            params![path],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM note_history_base WHERE note_path=?1",
            params![path],
        )
        .map_err(|e| e.to_string())?;

        tx.execute("DELETE FROM knowledge_notes WHERE id=?1", params![id])
            .map_err(|e| e.to_string())?;
    }

    tx.commit().map_err(|e| e.to_string())?;
    let _ = paging::rebuild_topics(conn, vault_id);
    Ok(stale.len())
}

fn rekey_legacy_path(tx: &Connection, old: &str, new: &str) -> Result<(), String> {
    for (table, column) in [
        ("knowledge_embedding_provenance", "path"),
        ("notes", "id"),
        ("notes", "path"),
        ("aliases", "note_id"),
        ("tags", "note_id"),
        ("embeddings", "note_id"),
        ("block_embeddings", "note_id"),
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("links", "source"),
        ("links", "target"),
        ("denied_links", "note_path"),
        ("note_history_base", "note_path"),
        ("note_history_deltas", "note_path"),
        ("document_outputs", "path"),
    ] {
        tx.execute(
            &format!("UPDATE {table} SET {column}=?2 WHERE {column}=?1"),
            params![old, new],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Merges a duplicate note stored under an alias path into the canonical row.
fn merge_duplicate_note(
    tx: &Connection,
    old_id: &str,
    old: &str,
    new: &str,
) -> Result<(), String> {
    // Keep the canonical legacy `notes` row (or promote the alias row if the
    // canonical knowledge row never had a legacy counterpart).
    tx.execute(
        "INSERT OR IGNORE INTO notes(id,title,path,updated_at)
         SELECT ?1,title,?1,updated_at FROM notes WHERE id=?2",
        params![new, old],
    )
    .map_err(|e| e.to_string())?;
    // Preserve version history when the canonical path has none yet.
    let new_has_history: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM note_history_base WHERE note_path=?1)",
            [new],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !new_has_history {
        tx.execute(
            "UPDATE OR IGNORE note_history_base SET note_path=?1 WHERE note_path=?2",
            params![new, old],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE note_history_deltas SET note_path=?1 WHERE note_path=?2",
            params![new, old],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute(
        "DELETE FROM note_history_deltas WHERE note_path=?1",
        [old],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM note_history_base WHERE note_path=?1", [old])
        .map_err(|e| e.to_string())?;
    for sql in [
        "INSERT OR IGNORE INTO embeddings(note_id,vector,updated_at)
         SELECT ?1,vector,updated_at FROM embeddings WHERE note_id=?2",
        "INSERT OR IGNORE INTO block_embeddings(note_id,block_id,text,vector,updated_at)
         SELECT ?1,block_id,text,vector,updated_at FROM block_embeddings WHERE note_id=?2",
        "INSERT OR IGNORE INTO tags(note_id,tag_name)
         SELECT ?1,tag_name FROM tags WHERE note_id=?2",
        "INSERT INTO aliases(alias,note_id)
         SELECT alias,?1 FROM aliases a WHERE a.note_id=?2
         AND NOT EXISTS (SELECT 1 FROM aliases b WHERE b.note_id=?1 AND b.alias=a.alias)",
    ] {
        tx.execute(sql, params![new, old])
            .map_err(|e| e.to_string())?;
    }
    for (table, column) in [
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("links", "source"),
        ("links", "target"),
        ("denied_links", "note_path"),
        ("document_outputs", "path"),
    ] {
        tx.execute(
            &format!("UPDATE OR IGNORE {table} SET {column}=?2 WHERE {column}=?1"),
            params![old, new],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            &format!("DELETE FROM {table} WHERE {column}=?1"),
            [old],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute("DELETE FROM notes WHERE id=?1 OR path=?1", [old])
        .map_err(|e| e.to_string())?;
    delete_note_fts(tx, old_id)?;
    for sql in [
        "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1",
        "DELETE FROM knowledge_note_meta WHERE note_id=?1",
        "DELETE FROM knowledge_edges WHERE source=?1",
        "DELETE FROM knowledge_blocks WHERE note_id=?1",
    ] {
        tx.execute(sql, [old_id]).map_err(|e| e.to_string())?;
    }
    tx.execute(
        "DELETE FROM knowledge_embedding_provenance WHERE path=?1",
        [old],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM knowledge_notes WHERE id=?1", [old_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Rewrites note rows persisted under a legacy alias spelling (mapped drive
/// letter, symlinked vault root) to the active canonical root before a full
/// reindex. Keeps note ids, history, tags, aliases and embeddings intact.
pub fn reconcile_vault_aliases(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<usize, String> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id,path FROM knowledge_notes WHERE vault_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut rewrites: Vec<(String, String, String)> = Vec::new();
    let mut unresolved: Vec<(String, String)> = Vec::new();
    for (id, path) in rows {
        if crate::path_util::relative_to(root, Path::new(&path)).is_some() {
            continue;
        }
        let Ok(resolved) = crate::path_util::canonicalize_lenient(Path::new(&path)) else {
            unresolved.push((id, path));
            continue;
        };
        if crate::path_util::relative_to(root, &resolved).is_none() {
            unresolved.push((id, path));
            continue;
        }
        let new_path = crate::path_util::path_id(&resolved);
        if new_path != path {
            rewrites.push((id, path, new_path));
        }
    }
    if rewrites.is_empty() && unresolved.is_empty() {
        return Ok(0);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;
    let mut rewritten_paths = Vec::new();
    let mut count = 0usize;
    for (id, old, new) in rewrites {
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM knowledge_notes WHERE path=?1",
                [new.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match existing {
            None => {
                tx.execute(
                    "UPDATE knowledge_notes SET path=?1,revision=revision+1,updated_at=unixepoch() WHERE id=?2",
                    params![new, id],
                )
                .map_err(|e| e.to_string())?;
                rekey_legacy_path(&tx, &old, &new)?;
                rewritten_paths.push(new);
            }
            Some(other) if other == id => {}
            Some(_) => {
                merge_duplicate_note(&tx, &id, &old, &new)?;
                rewritten_paths.push(new);
            }
        }
        count += 1;
    }
    // Rows still pointing at an unmounted drive or dead symlink belong to this
    // vault but can no longer be resolved; drop them so they don't linger as
    // duplicate graph ghosts beside the canonical rows the reindex creates.
    for (id, path) in unresolved {
        delete_note_fts(&tx, &id)?;
        for sql in [
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1 OR note_id=?2",
            "DELETE FROM knowledge_note_meta WHERE note_id=?1",
            "DELETE FROM knowledge_edges WHERE source=?1 OR target_ref=?2",
            "DELETE FROM knowledge_blocks WHERE note_id=?1",
        ] {
            let binds: Vec<&dyn rusqlite::ToSql> = if sql.contains("?2") {
                vec![&id, &path]
            } else {
                vec![&id]
            };
            tx.execute(sql, binds.as_slice())
                .map_err(|e| e.to_string())?;
        }
        for (table, column) in [
            ("knowledge_embedding_provenance", "path"),
            ("aliases", "note_id"),
            ("tags", "note_id"),
            ("embeddings", "note_id"),
            ("block_embeddings", "note_id"),
            ("backlinks", "source_path"),
            ("backlinks", "target_path"),
            ("links", "source"),
            ("links", "target"),
            ("denied_links", "note_path"),
            ("note_history_base", "note_path"),
            ("note_history_deltas", "note_path"),
            ("document_outputs", "path"),
            ("notes", "id"),
            ("notes", "path"),
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE {column}=?1"),
                [path.as_str()],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "DELETE FROM knowledge_embedding_provenance WHERE path=?1",
            [path.as_str()],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM knowledge_notes WHERE id=?1", [id])
            .map_err(|e| e.to_string())?;
        count += 1;
    }
    tx.execute(
        "UPDATE knowledge_vaults SET revision=revision+1 WHERE id=?1",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    let _ = paging::rebuild_topics(conn, vault_id);
    for path in rewritten_paths {
        let _ = refresh_meta_fts(conn, &path);
    }
    Ok(count)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEvent {
    pub sequence: i64,
    pub vault_id: String,
    pub kind: String,
    pub entity_id: String,
}
pub fn emit(
    app: &tauri::AppHandle,
    c: &Connection,
    vault: &str,
    kind: &str,
    id: &str,
) -> Result<(), String> {
    c.execute(
        "INSERT INTO knowledge_events(vault_id,kind,entity_id) VALUES (?1,?2,?3)",
        params![vault, kind, id],
    )
    .map_err(|e| e.to_string())?;
    app.emit(
        "knowledge-event",
        RuntimeEvent {
            sequence: c.last_insert_rowid(),
            vault_id: vault.into(),
            kind: kind.into(),
            entity_id: id.into(),
        },
    )
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub fn knowledge_snapshot(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let s = current(&app)?;
    let c = crate::db::init_db(&app)?;
    let revision: i64 = c
        .query_row(
            "SELECT revision FROM knowledge_vaults WHERE id=?1",
            [&s.vault_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let sequence: i64 = c
        .query_row(
            "SELECT coalesce(max(sequence),0) FROM knowledge_events WHERE vault_id=?1",
            [&s.vault_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"scope":s,"revision":revision,"sequence":sequence}))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        schema::migrate(&c).unwrap();
        vault(&c, Path::new("/vault")).unwrap();
        c
    }
    fn ids(c: &Connection) -> Vec<String> {
        let mut s = c
            .prepare("SELECT id FROM knowledge_blocks WHERE deleted=0 ORDER BY ordinal")
            .unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    #[test]
    fn identity_survives_reorder_and_bounded_edit() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        sync(&c, &v, "/vault/a.md", "First\n\nMiddle\n\nLast").unwrap();
        let a = ids(&c);
        sync(&c, &v, "/vault/a.md", "First\n\nMiddle edited\n\nLast").unwrap();
        assert_eq!(a, ids(&c));
        sync(&c, &v, "/vault/a.md", "Last\n\nFirst\n\nMiddle edited").unwrap();
        let b = ids(&c);
        assert_eq!(b, vec![a[2].clone(), a[0].clone(), a[1].clone()]);
    }
    #[test]
    fn sync_normalizes_path_identity() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        let (id, _) = sync(&c, &v, "/vault/a.md", "Same").unwrap();
        // An equivalent spelling must update the same row instead of inserting
        // a second note. This is the check that prevents duplicate graph nodes.
        let (same, changed) = sync(&c, &v, "/vault/./a.md", "Same").unwrap();
        assert_eq!(id, same);
        assert!(!changed);
        let count: i64 = c
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1",
                [&v],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn duplicates_are_not_silently_retargeted() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        sync(&c, &v, "/vault/a.md", "Same\n\nSame").unwrap();
        let a = ids(&c);
        sync(&c, &v, "/vault/a.md", "Same\n\nOther").unwrap();
        assert!(ids(&c).iter().all(|b| !a.contains(b)));
    }

    #[test]
    fn sync_indexes_metadata_row_with_aliases_tags_folders_and_anchors() {
        let c = setup();
        c.execute_batch(
            "CREATE TABLE aliases(note_id TEXT, alias TEXT);
             CREATE TABLE tags(note_id TEXT, tag_name TEXT);",
        )
        .unwrap();
        let v = vault(&c, Path::new("/vault")).unwrap();
        super::sync(
            &c,
            &v,
            "/vault/Biology/Cell.md",
            "# Mitochondria\n\nATP energy ^energy-anchor",
        )
        .unwrap();
        c.execute(
            "INSERT INTO aliases VALUES ('/vault/Biology/Cell.md','Plasma Membrane')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tags VALUES ('/vault/Biology/Cell.md','@cytology')",
            [],
        )
        .unwrap();
        refresh_meta_fts(&c, "/vault/Biology/Cell.md").unwrap();
        let (block_id, title, text): (String, String, String) = c
            .query_row(
                "SELECT f.block_id,f.title,f.text FROM knowledge_fts f
                 JOIN knowledge_note_meta m ON m.fts_rowid=f.rowid
                 WHERE m.note_id=(SELECT id FROM knowledge_notes WHERE path='/vault/Biology/Cell.md')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(block_id, "__meta__");
        assert_eq!(title, "Cell");
        for expected in ["Plasma Membrane", "cytology", "Biology", "^energy-anchor"] {
            assert!(text.contains(expected), "meta text missing {expected}: {text}");
        }
        let indexed: String = c
            .query_row(
                "SELECT text FROM knowledge_fts WHERE block_id=(SELECT id FROM knowledge_blocks WHERE kind='paragraph' AND deleted=0 LIMIT 1)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(indexed.starts_with("Mitochondria\n"), "{indexed}");
        // Removing the note clears both the FTS metadata row and its mapping.
        remove(&c, "/vault/Biology/Cell.md").unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_note_meta", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn citation_links_do_not_create_knowledge_edges() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        sync(
            &c,
            &v,
            "/vault/a.md",
            "Fact.[[1]](https://x#cite_note-1) and [[Real Note]]",
        )
        .unwrap();
        let mut stmt = c
            .prepare("SELECT target_ref FROM knowledge_edges ORDER BY target_ref")
            .unwrap();
        let targets = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        assert_eq!(targets, vec!["Real Note"]);
    }
}

pub fn dictionary(conn: &Connection, vault_id: &str) -> Result<Vec<(String, String)>, String> {
    let mut stmt=conn.prepare("SELECT path,title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 UNION SELECT a.note_id,a.alias FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id WHERE n.vault_id=?1 AND n.deleted=0 ORDER BY 2,1").map_err(|e|e.to_string())?;
    let rows = stmt
        .query_map([vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Returns the note-linker dictionary only for small vaults. Large vaults use
/// the cached `large_vault` index state (set during migration and indexing) so
/// per-save callers never load 100k+ titles/aliases just to discard them.
pub fn dictionary_for_auto_link(
    conn: &Connection,
    vault_id: &str,
    max_titles: usize,
) -> Result<Option<Vec<(String, String)>>, String> {
    if index_state_get(conn, vault_id, "large_vault").as_deref() == Some("1") {
        return Ok(None);
    }
    let dictionary = dictionary(conn, vault_id)?;
    if dictionary.len() > max_titles {
        let _ = index_state_set(conn, vault_id, "large_vault", "1");
        return Ok(None);
    }
    Ok(Some(dictionary))
}
pub fn validate_path(app: &tauri::AppHandle, path: &Path) -> Result<(), String> {
    let scope = current(app)?;
    let resolved = crate::path_util::canonicalize_lenient(path)
        .map_err(|_| "Path is outside the active vault".to_string())?;
    if crate::path_util::relative_to(&scope.root, &resolved).is_none() {
        return Err("Path is outside the active vault".into());
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeBlock {
    pub id: String,
    pub note_id: String,
    pub text: String,
    pub kind: String,
    pub heading_path: serde_json::Value,
    pub anchor: Option<String>,
    pub hash: String,
    pub ordinal: i64,
    pub start_line: i64,
    pub end_line: i64,
    pub source_id: Option<String>,
    pub source_page: Option<i64>,
    pub source_bbox: Option<String>,
    pub updated_at: i64,
}
#[tauri::command]
pub fn get_knowledge_blocks(
    app: tauri::AppHandle,
    note_id: String,
    offset: usize,
    limit: usize,
) -> Result<Vec<KnowledgeBlock>, String> {
    let scope = current(&app)?;
    let c = crate::db::init_db(&app)?;
    let mut st=c.prepare("SELECT b.id,b.note_id,b.text,b.kind,b.heading_path,b.anchor,b.hash,b.ordinal,b.start_line,b.end_line,b.source_id,b.source_page,b.source_bbox,b.updated_at FROM knowledge_blocks b JOIN knowledge_notes n ON n.id=b.note_id WHERE n.vault_id=?1 AND (n.id=?2 OR n.path=?2) AND n.deleted=0 AND b.deleted=0 ORDER BY b.ordinal LIMIT ?3 OFFSET ?4").map_err(|e|e.to_string())?;
    let rows = st
        .query_map(
            params![
                scope.vault_id,
                note_id,
                limit.clamp(1, 100) as i64,
                offset as i64
            ],
            |r| {
                Ok(KnowledgeBlock {
                    id: r.get(0)?,
                    note_id: r.get(1)?,
                    text: r.get(2)?,
                    kind: r.get(3)?,
                    heading_path: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    anchor: r.get(5)?,
                    hash: r.get(6)?,
                    ordinal: r.get(7)?,
                    start_line: r.get(8)?,
                    end_line: r.get(9)?,
                    source_id: r.get(10)?,
                    source_page: r.get(11)?,
                    source_bbox: r.get(12)?,
                    updated_at: r.get(13)?,
                })
            },
        )
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}
#[cfg(test)]
mod incremental_tests {
    use super::*;
    #[test]
    fn unchanged_blocks_keep_their_fts_rows_and_deleted_notes_can_return() {
        let c = Connection::open_in_memory().unwrap();
        schema::migrate(&c).unwrap();
        let v = vault(&c, Path::new("/v")).unwrap();
        sync(&c, &v, "/v/n.md", "First\n\nMiddle\n\nLast").unwrap();
        let first: i64 = c
            .query_row(
                "SELECT fts_rowid FROM knowledge_blocks WHERE text='First'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        sync(&c, &v, "/v/n.md", "First\n\nEdited middle\n\nLast").unwrap();
        assert_eq!(
            first,
            c.query_row(
                "SELECT fts_rowid FROM knowledge_blocks WHERE text='First'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_fts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            4
        );
        remove(&c, "/v/n.md").unwrap();
        sync(&c, &v, "/v/n.md", "First\n\nEdited middle\n\nLast").unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_fts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            4
        );
    }
    #[test]
    fn parallel_index_writers_keep_consistent_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let c = Connection::open(&path).unwrap();
        schema::migrate(&c).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        let v = vault(&c, Path::new("/v")).unwrap();
        let handles: Vec<_> = (0..4)
            .map(|worker| {
                let path = path.clone();
                let v = v.clone();
                std::thread::spawn(move || {
                    let c = Connection::open(path).unwrap();
                    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
                    for n in 0..20 {
                        sync(
                            &c,
                            &v,
                            &format!("/v/{worker}-{n}.md"),
                            &format!("Unique {worker} {n}"),
                        )
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_notes", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            80
        );
    }
}

#[cfg(test)]
mod vault_alias_tests {
    use super::*;

    #[test]
    fn vault_row_migrates_verbatim_root_without_changing_id() {
        let db = crate::db::Database::open(":memory:").unwrap();
        db.conn
            .execute(
                "INSERT INTO knowledge_vaults(id,root) VALUES ('v-legacy', ?1)",
                [r"\\?\C:\Vaults\Research"],
            )
            .unwrap();
        let id = vault(&db.conn, Path::new("C:/Vaults/Research")).unwrap();
        assert_eq!(id, "v-legacy");
        let root: String = db
            .conn
            .query_row(
                "SELECT root FROM knowledge_vaults WHERE id='v-legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(root, "C:/Vaults/Research");
    }

    #[cfg(unix)]
    #[test]
    fn aliased_note_paths_are_rekeyed_preserving_ids_history_and_legacy_rows() {
        use std::os::unix::fs::symlink;
        let real = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        std::fs::write(real.path().join("Note.md"), "# Note @physics").unwrap();
        let alias = parent.path().join("vault-link");
        symlink(real.path(), &alias).unwrap();

        let root = crate::path_util::canonical_path(real.path()).unwrap();
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = vault(&db.conn, &root).unwrap();
        let old_path = crate::path_util::path_id(&alias.join("Note.md"));
        let new_path = crate::path_util::path_id(&root.join("Note.md"));
        assert_ne!(old_path, new_path);

        sync(&db.conn, &vault_id, &old_path, "# Note @physics").unwrap();
        crate::db::upsert_note(&db.conn, &old_path, "Note", &old_path, &[]).unwrap();
        crate::db::sync_note_tags(&db.conn, &old_path, "# Note @physics").unwrap();
        db.conn
            .execute(
                "INSERT INTO note_history_base(note_path,original_content) VALUES (?1,'# Note')",
                [&old_path],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO note_history_deltas(note_path,delta_patch) VALUES (?1,'patch')",
                [&old_path],
            )
            .unwrap();
        let old_id: String = db
            .conn
            .query_row(
                "SELECT id FROM knowledge_notes WHERE path=?1",
                [&old_path],
                |r| r.get(0),
            )
            .unwrap();

        assert_eq!(
            reconcile_vault_aliases(&db.conn, &vault_id, &root).unwrap(),
            1
        );
        assert_eq!(
            reconcile_vault_aliases(&db.conn, &vault_id, &root).unwrap(),
            0
        );
        let stored: (String, String) = db
            .conn
            .query_row(
                "SELECT id,path FROM knowledge_notes WHERE vault_id=?1",
                [&vault_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, (old_id, new_path.clone()));
        let legacy_rows: Vec<(String, String)> = db
            .conn
            .prepare("SELECT id,path FROM notes")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            legacy_rows,
            vec![(new_path.clone(), new_path.clone())]
        );
        let tags: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM tags WHERE note_id=?1",
                [&new_path],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tags > 0);
        let history: String = db
            .conn
            .query_row(
                "SELECT note_path FROM note_history_base WHERE note_path=?1",
                [&new_path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(history, new_path);
        let deltas: Vec<String> = db
            .conn
            .prepare("SELECT note_path FROM note_history_deltas WHERE delta_patch='patch'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(deltas, vec![new_path]);
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_alias_and_canonical_rows_merge_without_ghosts() {
        use std::os::unix::fs::symlink;
        let real = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        std::fs::write(real.path().join("Note.md"), "# Note").unwrap();
        let alias = parent.path().join("vault-link");
        symlink(real.path(), &alias).unwrap();

        let root = crate::path_util::canonical_path(real.path()).unwrap();
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = vault(&db.conn, &root).unwrap();
        let old_path = crate::path_util::path_id(&alias.join("Note.md"));
        let new_path = crate::path_util::path_id(&root.join("Note.md"));
        sync(&db.conn, &vault_id, &new_path, "# Note").unwrap();
        sync(&db.conn, &vault_id, &old_path, "# Note").unwrap();
        crate::db::upsert_note(&db.conn, &old_path, "Note", &old_path, &[]).unwrap();
        crate::db::sync_note_tags(&db.conn, &old_path, "# Note @alias-tag").unwrap();
        db.conn
            .execute(
                "INSERT INTO note_history_base(note_path,original_content) VALUES (?1,'# Note')",
                [&old_path],
            )
            .unwrap();

        assert_eq!(
            reconcile_vault_aliases(&db.conn, &vault_id, &root).unwrap(),
            1
        );
        let rows: Vec<(String, String)> = db
            .conn
            .prepare("SELECT id,path FROM knowledge_notes WHERE vault_id=?1")
            .unwrap()
            .query_map([&vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, new_path);
        let legacy_old: i64 = db
            .conn
            .query_row("SELECT count(*) FROM notes WHERE id=?1", [&old_path], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(legacy_old, 0);
        let history: String = db
            .conn
            .query_row(
                "SELECT note_path FROM note_history_base WHERE original_content='# Note'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(history, new_path);
        let tags: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM tags WHERE note_id=?1",
                [&new_path],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tags > 0);
    }
}

#[cfg(test)]
mod tag_reconcile_tests {
    use super::*;

    #[test]
    fn reconcile_tags_heals_previously_polluted_vault_tags() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = vault(&db.conn, &root).unwrap();
        let path = crate::path_util::path_id(&root.join("video.md"));
        let content = "https://www.youtube.com/@kencarson\n@keyframes spin\nBody @Physics and (@research)\n";
        std::fs::write(&path, content).unwrap();
        sync(&db.conn, &vault_id, &path, content).unwrap();
        crate::db::upsert_note(&db.conn, &path, "video", &path, &[]).unwrap();
        // Simulate stale tag pollution written by the old parser.
        db.conn
            .execute(
                "INSERT INTO tags(note_id, tag_name) VALUES (?1, 'kencarson'), (?1, 'keyframes')",
                [&path],
            )
            .unwrap();

        let synced = reconcile_tags(&db.conn, &vault_id).unwrap();
        assert_eq!(synced, 1);

        let mut stmt = db
            .conn
            .prepare("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY lower(tag_name)")
            .unwrap();
        let tags: Vec<String> = stmt
            .query_map([&path], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(tags, vec!["Physics".to_string(), "research".to_string()]);
    }
}

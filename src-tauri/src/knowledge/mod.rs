//! Vault-scoped service boundary. Path-based IPC remains a compatibility layer.
pub mod agent;
pub mod blocks;
pub mod documents;
pub mod gateway;
pub mod jobs;
pub mod models;
pub mod note_io;
pub mod operations;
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

#[allow(unused_imports)]
pub(crate) use schema::{start_index_maintenance, IntoAppHandle};

#[derive(Default)]
pub struct KnowledgeRuntime {
    pub active: Mutex<Option<Scope>>,
    pub embeddings: std::sync::Arc<
        Mutex<Option<Result<std::sync::Arc<crate::engine::embeddings::EmbeddingEngine>, String>>>,
    >,
    pub embed_lock: std::sync::Arc<Mutex<()>>,
    pub http: std::sync::OnceLock<reqwest::Client>,
    pub approvals: Mutex<HashMap<String, models::Approval>>,
    /// In-memory logical path overlay for in-flight virtual relocations.
    pub path_router: std::sync::Arc<crate::relocation::PathRouter>,
    /// Number of the newest request to open a vault. An older request that
    /// only now reaches activation must not replace the newer vault.
    latest_open: std::sync::atomic::AtomicU64,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub vault_id: String,
    pub root: PathBuf,
    pub generation: String,
}

impl KnowledgeRuntime {
    /// Registers a request to open a vault. `sequence` is the caller's own
    /// increasing number, so requests keep their order even when the backend
    /// runs them out of order.
    pub(crate) fn request_open(&self, sequence: Option<u64>) -> u64 {
        use std::sync::atomic::Ordering::SeqCst;
        match sequence {
            Some(sequence) => {
                self.latest_open.fetch_max(sequence, SeqCst);
                sequence
            }
            None => self.latest_open.fetch_add(1, SeqCst) + 1,
        }
    }

    pub(crate) fn latest_open(&self) -> u64 {
        self.latest_open.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The active scope, only if it belongs to `root`. Background work uses
    /// this instead of activating, so it can never bring an old vault back.
    pub(crate) fn scope_for(&self, root: &Path) -> Result<Scope, String> {
        self.active
            .lock()
            .map_err(|_| "Runtime unavailable")?
            .clone()
            .filter(|scope| crate::path_util::same_root(&scope.root, root))
            .ok_or_else(|| "VAULT_CHANGED: The vault is no longer active".to_string())
    }

    /// Whether `scope` is still the active activation.
    pub(crate) fn is_current(&self, scope: &Scope) -> bool {
        self.active
            .lock()
            .ok()
            .and_then(|active| active.as_ref().map(|s| s.generation == scope.generation))
            .unwrap_or(false)
    }
}

/// Everything activation reads from the database. None of it depends on the
/// number of notes. The flag asks for the one-time legacy tag pass, which does.
pub(crate) fn prepare_activation(
    conn: &Connection,
    root: PathBuf,
    alias: Option<String>,
) -> Result<(Scope, bool), String> {
    let id = vault_with_alias(conn, &root, alias)?;
    let scope = Scope {
        vault_id: id,
        root,
        generation: uuid::Uuid::new_v4().to_string(),
    };
    operations::recover(conn, &scope)?;
    documents::recover_batches(conn, &scope)?;
    let reconciled: i64 = conn
        .query_row(
            "SELECT COALESCE(tags_reconciled_v1,0) FROM knowledge_vaults WHERE id=?1",
            [&scope.vault_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok((scope, reconciled == 0))
}

/// Runs the legacy tag pass on its own thread, once per vault at a time. It
/// reads every note of the vault, so it must not delay opening it.
fn start_legacy_tag_reconcile(app: &tauri::AppHandle, scope: &Scope) {
    static RUNNING: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    let running = RUNNING.get_or_init(Default::default);
    if !running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(scope.vault_id.clone())
    {
        return;
    }
    let app = app.clone();
    let scope = scope.clone();
    std::thread::spawn(move || {
        let result = crate::db::init_db(&app).and_then(|conn| {
            reconcile_legacy_tags(&conn, &scope.vault_id, || {
                app.state::<KnowledgeRuntime>().scope_for(&scope.root).is_ok()
            })
        });
        if let Err(error) = result {
            log::warn!("legacy tag reconcile: {error}");
        }
        running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&scope.vault_id);
    });
}

/// Legacy vaults are tag-reconciled once; the per-vault stamp is only written
/// after a complete pass, so an interrupted one runs again next time.
pub(crate) fn reconcile_legacy_tags(
    conn: &Connection,
    vault_id: &str,
    keep_going: impl Fn() -> bool,
) -> Result<(), String> {
    if reconcile_tags_while(conn, vault_id, keep_going)?.is_some() {
        conn.execute(
            "UPDATE knowledge_vaults SET tags_reconciled_v1=1 WHERE id=?1",
            [vault_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Activates `root` unless `wanted` says a newer request has replaced this one.
pub(crate) fn activate_if(
    app: &tauri::AppHandle,
    root: &Path,
    wanted: impl Fn() -> bool,
) -> Result<Scope, String> {
    // Resolved before the lock: a slow network drive must not block saves.
    let root = crate::path_util::resolve_vault_root(root)?;
    let alias = find_vault_alias(
        &crate::db::init_db(app)?,
        &root,
        resolve_stored_root,
        VAULT_ALIAS_LIMIT,
    )?;
    let _mutation = operations::lock()?;
    if !wanted() {
        return Err("SUPERSEDED: A newer vault was opened".into());
    }
    let state = app.state::<KnowledgeRuntime>();
    // `active` is only held to read or replace the value: commands read it from
    // the window thread. Activations are serialized by the mutation lock.
    let active = state.active.lock().map_err(|_| "Runtime unavailable")?.clone();
    if let Some(s) = active.filter(|s| s.root == root) {
        jobs::record_vault_generation(&s);
        return Ok(s);
    }
    let conn = crate::db::init_db(app)?;
    let (scope, legacy_tags) = prepare_activation(&conn, root, alias)?;
    *state.active.lock().map_err(|_| "Runtime unavailable")? = Some(scope.clone());
    crate::db::pool::shared().clear();
    crate::relocation::recover_pending(app, &conn, &scope)?;
    jobs::vault_generation_changed(&scope);
    *state.embeddings.lock().unwrap() = None;
    state.approvals.lock().unwrap().clear();
    crate::topics::invalidate_topic_cache();
    crate::db::start_index_maintenance(app);
    crate::db::resume_topic_renames_best_effort(app);
    crate::topics::prepare_beside(app);
    if legacy_tags {
        start_legacy_tag_reconcile(app, &scope);
    }
    Ok(scope)
}
/// Re-synchronizes topic tags for existing vault notes from disk.
///
/// The whole pass in one call; activation uses the stoppable form.
#[cfg(test)]
pub fn reconcile_tags(conn: &Connection, vault_id: &str) -> Result<usize, String> {
    reconcile_tags_while(conn, vault_id, || true).map(Option::unwrap_or_default)
}

/// `None` when `keep_going` stopped the pass before it was complete. Each chunk
/// holds the mutation lock, so a concurrent save is never overwritten by the
/// older content read here.
fn reconcile_tags_while(
    conn: &Connection,
    vault_id: &str,
    keep_going: impl Fn() -> bool,
) -> Result<Option<usize>, String> {
    if !table_exists(conn, "tags") || !table_exists(conn, "notes") {
        return Ok(Some(0));
    }
    // Read and written under one hold of the mutation lock, so kept small.
    const CHUNK: usize = 20;
    let mut cursor = String::new();
    let mut synced = 0usize;
    loop {
        if !keep_going() {
            return Ok(None);
        }
        let _mutation = operations::lock_batch()?;
        let paths: Vec<String> = {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT path FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0 AND path > ?2
                     ORDER BY path LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![vault_id, &cursor, CHUNK as i64], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if paths.is_empty() {
            break;
        }
        let page_len = paths.len();
        if let Some(last) = paths.last() {
            cursor = last.clone();
        }
        // Read files outside the write transaction, one bounded chunk at a time.
        let mut batch: Vec<(String, String)> = Vec::with_capacity(page_len);
        for path in &paths {
            if let Ok(content) = std::fs::read_to_string(path) {
                batch.push((path.clone(), content));
            }
        }
        if !batch.is_empty() {
            let tx = crate::db::begin_immediate(conn)?;
            for (path, content) in &batch {
                let title = Path::new(path)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let aliases = crate::note_properties::list(content, "aliases");
                let _ = crate::db::upsert_note_in_tx(&tx, path, &title, path, &aliases);
                if crate::db::sync_note_tags_in_tx(&tx, path, content).is_ok() {
                    synced += 1;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        if page_len < CHUNK {
            break;
        }
    }
    let root: Option<String> = conn
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(root) = root {
        let prefix = crate::vault_tree::vault_path_prefix(&root);
        let upper = crate::vault_tree::prefix_upper_bound(&prefix);
        let mut batches = 0usize;
        while batches < 10_000 {
            if !keep_going() {
                return Ok(None);
            }
            let _mutation = operations::lock_batch()?;
            crate::topics::mark_selected(
                conn,
                "SELECT note_id FROM tags WHERE note_id >= ?1 AND note_id < ?2
                 AND note_id NOT IN (SELECT id FROM notes) LIMIT 100",
                [&prefix, &upper],
            );
            let removed = conn
                .execute(
                    "DELETE FROM tags WHERE rowid IN (
                       SELECT rowid FROM tags
                       WHERE note_id >= ?1 AND note_id < ?2
                         AND note_id NOT IN (SELECT id FROM notes)
                       LIMIT 100
                     )",
                    params![&prefix, &upper],
                )
                .map_err(|e| e.to_string())?;
            if removed == 0 {
                break;
            }
            crate::db::bump_tag_generation(conn)?;
            batches += 1;
        }
    }
    Ok(Some(synced))
}

pub fn current(app: &tauri::AppHandle) -> Result<Scope, String> {
    app.state::<KnowledgeRuntime>()
        .active
        .lock()
        .map_err(|_| "Runtime unavailable")?
        .clone()
        .ok_or("Open a vault first".into())
}
/// How long opening a vault waits, in total, for the roots of other vaults to
/// resolve.
const VAULT_ALIAS_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

fn resolve_stored_root(stored: &Path) -> Option<PathBuf> {
    crate::path_util::resolve_vault_root(stored).ok()
}

fn stored_vaults(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    let mut stmt = conn
        .prepare("SELECT id,root FROM knowledge_vaults")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// The stored vault whose root is another spelling of `root` (a symlinked
/// parent directory or a mapped drive in rows of older builds). Only rows that
/// do not match as text are resolved, each on its own thread because a dead
/// drive can block for a long time; a root not resolved within `limit` counts
/// as a different vault. `root` itself was just resolved, so its drive answers.
pub(crate) fn find_vault_alias(
    conn: &Connection,
    root: &Path,
    resolve: impl Fn(&Path) -> Option<PathBuf> + Clone + Send + 'static,
    limit: std::time::Duration,
) -> Result<Option<String>, String> {
    let rows = stored_vaults(conn)?;
    if rows
        .iter()
        .any(|(_, stored)| crate::path_util::same_root(Path::new(stored), root))
    {
        return Ok(None);
    }
    let deadline = std::time::Instant::now() + limit;
    let (send, receive) = std::sync::mpsc::channel();
    for (id, stored) in rows {
        let (send, resolve, root) = (send.clone(), resolve.clone(), root.to_path_buf());
        std::thread::spawn(move || {
            let matches = resolve(Path::new(&stored))
                .is_some_and(|resolved| crate::path_util::same_root(&resolved, &root));
            if matches {
                let _ = send.send(id);
            }
        });
    }
    drop(send);
    let wait = deadline.saturating_duration_since(std::time::Instant::now());
    Ok(receive.recv_timeout(wait).ok())
}

/// The id of the vault at `root`, created if needed. `alias` is what
/// `find_vault_alias` found for it.
fn vault_with_alias(conn: &Connection, root: &Path, alias: Option<String>) -> Result<String, String> {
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
    let existing = stored_vaults(conn)?
        .into_iter()
        .find(|(_, stored)| crate::path_util::same_root(Path::new(stored), Path::new(&root)))
        .map(|(id, _)| id)
        .or(alias);
    if let Some(id) = existing {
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

pub fn vault(conn: &Connection, root: &Path) -> Result<String, String> {
    let canonical = PathBuf::from(crate::path_util::path_id(root));
    let alias = find_vault_alias(conn, &canonical, resolve_stored_root, VAULT_ALIAS_LIMIT)?;
    vault_with_alias(conn, &canonical, alias)
}

/// Whether an optional legacy table exists on this connection. Search and
/// metadata indexing tolerate databases that only carry the knowledge schema.
pub(crate) fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)")
        .and_then(|mut stmt| stmt.query_row([name], |r| r.get::<_, bool>(0)))
        .unwrap_or(false)
}

fn note_aliases(conn: &Connection, path: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare_cached(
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
    let Ok(mut stmt) = conn.prepare_cached(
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
            .prepare_cached(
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
        .prepare_cached("SELECT fts_rowid FROM knowledge_note_meta WHERE note_id=?1")
        .map_err(|e| e.to_string())?
        .query_row([note_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(rowid) = previous {
        let current: Option<(String, String)> = conn
            .prepare_cached("SELECT title,text FROM knowledge_fts WHERE rowid=?1")
            .map_err(|e| e.to_string())?
            .query_row([rowid], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((old_title, old_text)) = current {
            if old_title == title && old_text == text {
                return Ok(());
            }
            let updated = conn
                .prepare_cached("UPDATE knowledge_fts SET title=?2,text=?3 WHERE rowid=?1")
                .map_err(|e| e.to_string())?
                .execute(params![rowid, title, text])
                .map_err(|e| e.to_string())?;
            if updated > 0 {
                return Ok(());
            }
        }
        conn.prepare_cached("DELETE FROM knowledge_note_meta WHERE note_id=?1")
            .map_err(|e| e.to_string())?
            .execute([note_id])
            .map_err(|e| e.to_string())?;
    }
    conn.prepare_cached(
        "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES ('__meta__',?1,?2,?3)",
    )
    .map_err(|e| e.to_string())?
    .execute(params![note_id, title, text])
    .map_err(|e| e.to_string())?;
    let rowid = conn.last_insert_rowid();
    conn.prepare_cached(
        "INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES (?1,?2)
         ON CONFLICT(note_id) DO UPDATE SET fts_rowid=excluded.fts_rowid",
    )
    .map_err(|e| e.to_string())?
    .execute(params![note_id, rowid])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Deletes every FTS row owned by `note_id` using the stored rowids instead of
/// scanning `knowledge_fts` by the unindexed `note_id` column.
pub(crate) fn delete_note_fts_rows(conn: &Connection, note_id: &str) -> Result<(), String> {
    let rowids: Vec<i64> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT fts_rowid FROM knowledge_blocks
                 WHERE note_id=?1 AND fts_rowid IS NOT NULL
                 UNION ALL SELECT empty_fts_rowid FROM knowledge_notes
                 WHERE id=?1 AND empty_fts_rowid IS NOT NULL
                 UNION ALL SELECT fts_rowid FROM knowledge_note_meta
                 WHERE note_id=?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([note_id], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut delete = conn
        .prepare_cached("DELETE FROM knowledge_fts WHERE rowid=?1")
        .map_err(|e| e.to_string())?;
    for rowid in rowids {
        delete.execute([rowid]).map_err(|e| e.to_string())?;
    }
    conn.prepare_cached("UPDATE knowledge_blocks SET fts_rowid=NULL WHERE note_id=?1")
        .map_err(|e| e.to_string())?
        .execute([note_id])
        .map_err(|e| e.to_string())?;
    conn.prepare_cached("UPDATE knowledge_notes SET empty_fts_rowid=NULL WHERE id=?1")
        .map_err(|e| e.to_string())?
        .execute([note_id])
        .map_err(|e| e.to_string())?;
    conn.prepare_cached("DELETE FROM knowledge_note_meta WHERE note_id=?1")
        .map_err(|e| e.to_string())?
        .execute([note_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Rebuilds the synthetic `__meta__` FTS row for a note identified by path.
/// No-op when the path is not (or no longer) an active knowledge note.
pub fn refresh_meta_fts(conn: &Connection, path: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let row: Option<(String, String, String, String)> = conn
        .prepare_cached(
            "SELECT n.id,n.title,n.path,v.root
             FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id
             WHERE n.path=?1 AND n.deleted=0",
        )
        .map_err(|e| e.to_string())?
        .query_row([&path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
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
        delete_note_fts_rows(conn, &note.id)?;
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
    if changed {
        emit(app, &conn, &scope.vault_id, "note_changed", &id)?;
    }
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

/// The key `knowledge_edge_targets.target_key` is looked up by: the reference's
/// last path segment without a trailing `.md`, ASCII-lowercased to match
/// SQLite `NOCASE`.
pub(crate) fn link_target_key(reference: &str) -> String {
    let last = reference
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    let stem = last
        .len()
        .checked_sub(3)
        .filter(|at| last.is_char_boundary(*at) && last[*at..].eq_ignore_ascii_case(".md"))
        .map_or(last, |at| &last[..at]);
    stem.trim().to_ascii_lowercase()
}

/// Records that this build can no longer vouch for the derived tables when the
/// vault revision differs from the last one it wrote (an older Prism shares the
/// database), and restarts the `edge_targets` and resolved edge tasks. `unwritten_is_stale` also
/// treats an empty, never-stamped vault as stale.
pub(crate) fn note_foreign_writes(
    conn: &Connection,
    vault_id: &str,
    unwritten_is_stale: bool,
) -> Result<bool, String> {
    let foreign: bool = conn
        .prepare_cached(
            "SELECT NOT EXISTS(SELECT 1 FROM maintenance_state m
                 WHERE m.vault_id=v.id AND m.task='derived_revision'
                   AND m.cursor=CAST(v.revision AS TEXT))
               AND (?2 OR v.revision>0 OR EXISTS(SELECT 1 FROM maintenance_state m
                 WHERE m.vault_id=v.id AND m.task='derived_revision'))
             FROM knowledge_vaults v WHERE v.id=?1",
        )
        .map_err(|e| e.to_string())?
        .query_row(params![vault_id, unwritten_is_stale], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(false);
    if foreign {
        conn.prepare_cached(
            "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
             SELECT id,'derived_revision','stale',CAST(revision AS TEXT),unixepoch()
               FROM knowledge_vaults WHERE id=?1
             ON CONFLICT(vault_id,task) DO UPDATE SET
               state=excluded.state,cursor=excluded.cursor,updated_at=excluded.updated_at",
        )
        .map_err(|e| e.to_string())?
        .execute([vault_id])
        .map_err(|e| e.to_string())?;
        conn.prepare_cached(
            "UPDATE maintenance_state SET state='pending',cursor=NULL,updated_at=unixepoch()
             WHERE vault_id=?1 AND task='edge_targets'",
        )
        .map_err(|e| e.to_string())?
        .execute([vault_id])
        .map_err(|e| e.to_string())?;
        // Any state but `running` and `done` rebuilds the resolved edges.
        conn.prepare_cached(
            "UPDATE maintenance_state SET state='stale',cursor=NULL,updated_at=unixepoch()
             WHERE vault_id=?1 AND task=?2",
        )
        .map_err(|e| e.to_string())?
        .execute(params![vault_id, crate::resolver::RESOLVED_EDGES_TASK])
        .map_err(|e| e.to_string())?;
    }
    Ok(foreign)
}

/// The only way this build advances a vault revision: the new value is stamped
/// into `maintenance_state` in the caller's transaction.
pub(crate) fn bump_vault_revision(conn: &Connection, vault_id: &str) -> Result<(), String> {
    note_foreign_writes(conn, vault_id, false)?;
    conn.prepare_cached("UPDATE knowledge_vaults SET revision=revision+1 WHERE id=?1")
        .map_err(|e| e.to_string())?
        .execute([vault_id])
        .map_err(|e| e.to_string())?;
    // The upsert below costs far more, and all but the first call only update.
    let stamped = conn
        .prepare_cached(
            "UPDATE maintenance_state SET updated_at=unixepoch(),
               cursor=(SELECT CAST(revision AS TEXT) FROM knowledge_vaults WHERE id=?1)
             WHERE vault_id=?1 AND task='derived_revision'",
        )
        .map_err(|e| e.to_string())?
        .execute([vault_id])
        .map_err(|e| e.to_string())?;
    if stamped > 0 {
        return Ok(());
    }
    conn.prepare_cached(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         SELECT id,'derived_revision','done',CAST(revision AS TEXT),unixepoch()
           FROM knowledge_vaults WHERE id=?1
         ON CONFLICT(vault_id,task) DO UPDATE SET
           cursor=excluded.cursor,updated_at=excluded.updated_at",
    )
    .map_err(|e| e.to_string())?
    .execute([vault_id])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// True while derived rows may lag `knowledge_edges`. A vault never written by
/// this build counts as stale.
pub(crate) fn derived_data_stale(conn: &Connection, vault_id: &str) -> bool {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM maintenance_state m JOIN knowledge_vaults v ON v.id=m.vault_id
             WHERE m.vault_id=?1 AND m.task='derived_revision' AND m.state='done'
               AND m.cursor=CAST(v.revision AS TEXT))",
    )
    .and_then(|mut stmt| stmt.query_row([vault_id], |r| r.get::<_, bool>(0)))
    .map_or(true, |current| !current)
}

/// Whether `knowledge_edge_targets` can be relied on for this vault; readers
/// fall back to `knowledge_edges` until it is.
pub(crate) fn edge_targets_ready(conn: &Connection, vault_id: &str) -> bool {
    !derived_data_stale(conn, vault_id)
        && conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM maintenance_state
                 WHERE vault_id=?1 AND task='edge_targets' AND state='done')",
            )
            .and_then(|mut stmt| stmt.query_row([vault_id], |r| r.get::<_, bool>(0)))
            .unwrap_or(false)
}

pub fn sync(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    content: &str,
) -> Result<(String, bool), String> {
    let tx = crate::db::begin_immediate(conn)?;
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
    // Every caller uses this as the SQLite identity, so normalize here as the
    // single choke point. This is what stops a save/move from inserting a
    // mixed-separator or `\\?\` row alongside the indexed path.
    let path_owned = crate::path_util::path_id(Path::new(path));
    let path = path_owned.as_str();
    let tx = conn;
    let digest = blocks::hash(content);
    let title = Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let existing: Option<(String, String, i64, String)> = tx
        .prepare_cached(
            "SELECT id,hash,deleted,title FROM knowledge_notes WHERE path=?1 AND vault_id=?2 LIMIT 1",
        )
        .map_err(|e| e.to_string())?
        .query_row(params![path, vault_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((id, old, deleted, old_title)) = &existing {
        if old == &digest && *deleted == 0 && old_title == &title {
            let id = id.clone();
            let has_meta: bool = tx
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM knowledge_note_meta WHERE note_id=?1)")
                .map_err(|e| e.to_string())?
                .query_row([&id], |r| r.get(0))
                .unwrap_or(false);
            if !has_meta {
                refresh_meta_fts(&tx, path)?;
            }
            return Ok((id, false));
        }
    }
    let title_changed = existing
        .as_ref()
        .map_or(true, |e| e.3 != title || e.2 != 0);
    // A note with a new id has no rows of its own to compare or clear.
    let mut new_id = false;
    let id = match existing {
        Some((id, _, _, _)) => id,
        None => {
            // Only infer a move when exactly one absent file has this exact
            // content. The `(vault_id, hash)` index keeps this a seek.
            let mut stmt = tx
                .prepare_cached(
                    "SELECT id,path FROM knowledge_notes WHERE vault_id=?1 AND hash=?2 LIMIT 2",
                )
                .map_err(|e| e.to_string())?;
            let candidates = stmt
                .query_map(params![vault_id, digest], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            drop(stmt);
            if candidates.len() == 1 && !Path::new(&candidates[0].1).exists() {
                // The note leaves the path it was at.
                crate::topics::mark(&tx, &candidates[0].1);
                candidates[0].0.clone()
            } else {
                new_id = true;
                // Time ordered, so the indexes on ids grow at one end.
                uuid::Uuid::now_v7().to_string()
            }
        }
    };
    // A new body moves no count: its tags mark themselves.
    if title_changed {
        crate::topics::mark(&tx, path);
    }
    tx.prepare_cached("INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET path=excluded.path,title=excluded.title,hash=excluded.hash,deleted=0,revision=revision+1,updated_at=unixepoch()")
        .map_err(|e| e.to_string())?
        .execute(params![id, vault_id, path, title, digest])
        .map_err(|e| e.to_string())?;
    let old: Vec<(String, Option<String>, String, String, String)> = if new_id {
        Vec::new()
    } else {
        let mut stmt = tx
            .prepare_cached(
                "SELECT id,anchor,text,kind,heading_path FROM knowledge_blocks WHERE note_id=?1 AND deleted=0 ORDER BY ordinal",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let parsed = blocks::parse(content);
    let heading_jsons: Vec<String> = parsed
        .iter()
        .map(|b| serde_json::to_string(&b.heading_path).unwrap())
        .collect();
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
                && old[left + 1].4 == heading_jsons[i]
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
                || old[j].4 != heading_jsons[i]
            {
                changed.push(old[j].0.clone());
            }
        }
    }
    if !changed.is_empty() {
        let changed_json = serde_json::to_string(&changed).map_err(|e| e.to_string())?;
        let rowids: Vec<i64> = {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT fts_rowid FROM knowledge_blocks
                     WHERE note_id=?1 AND fts_rowid IS NOT NULL
                       AND id IN (SELECT value FROM json_each(?2))",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![&id, &changed_json], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        let mut delete_fts = tx
            .prepare_cached("DELETE FROM knowledge_fts WHERE rowid=?1")
            .map_err(|e| e.to_string())?;
        for rowid in rowids {
            delete_fts
                .execute([rowid])
                .map_err(|e| e.to_string())?;
        }
        drop(delete_fts);
        tx.prepare_cached(
            "DELETE FROM knowledge_edges WHERE source_block IN (SELECT value FROM json_each(?1))",
        )
        .map_err(|e| e.to_string())?
        .execute(params![&changed_json])
        .map_err(|e| e.to_string())?;
        tx.prepare_cached(
            "DELETE FROM knowledge_edge_targets WHERE source_block IN (SELECT value FROM json_each(?1))",
        )
        .map_err(|e| e.to_string())?
        .execute(params![&changed_json])
        .map_err(|e| e.to_string())?;
        tx.prepare_cached(
            "DELETE FROM block_vectors_i8 WHERE note_id=?1 AND block_id IN (SELECT value FROM json_each(?2))",
        )
        .map_err(|e| e.to_string())?
        .execute(params![&id, &changed_json])
        .map_err(|e| e.to_string())?;
        tx.prepare_cached(
            "DELETE FROM block_vectors_i8 WHERE note_id=?1 AND block_id IN (SELECT value FROM json_each(?2))",
        )
        .map_err(|e| e.to_string())?
        .execute(params![path, &changed_json])
        .map_err(|e| e.to_string())?;
        if !removed.is_empty() {
            let removed_json = serde_json::to_string(&removed).map_err(|e| e.to_string())?;
            tx.prepare_cached(
                "UPDATE knowledge_blocks SET deleted=1,fts_rowid=NULL
                 WHERE note_id=?1 AND id IN (SELECT value FROM json_each(?2))",
            )
            .map_err(|e| e.to_string())?
            .execute(params![&id, &removed_json])
            .map_err(|e| e.to_string())?;
        }
    }
    if !new_id {
        let empty_rowid: Option<i64> = tx
            .prepare_cached("SELECT empty_fts_rowid FROM knowledge_notes WHERE id=?1")
            .map_err(|e| e.to_string())?
            .query_row([&id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?
            .flatten();
        if let Some(rowid) = empty_rowid {
            tx.prepare_cached("DELETE FROM knowledge_fts WHERE rowid=?1")
                .map_err(|e| e.to_string())?
                .execute([rowid])
                .map_err(|e| e.to_string())?;
        }
        tx.prepare_cached("UPDATE knowledge_notes SET empty_fts_rowid=NULL WHERE id=?1")
            .map_err(|e| e.to_string())?
            .execute([&id])
            .map_err(|e| e.to_string())?;
        tx.prepare_cached("DELETE FROM knowledge_chunk_blocks WHERE note_id=?1")
            .map_err(|e| e.to_string())?
            .execute([&id])
            .map_err(|e| e.to_string())?;
    }
    for (i, b) in parsed.iter().enumerate() {
        if matched[i].is_some_and(|j| {
            !title_changed
                && old[j].2 == b.text
                && old[j].3 == b.kind
                && old[j].4 == heading_jsons[i]
        }) {
            let bid = old[matched[i].unwrap()].0.clone();
            tx.prepare_cached("UPDATE knowledge_blocks SET ordinal=?2,start_line=?3,end_line=?4 WHERE id=?1 AND (ordinal!=?2 OR start_line!=?3 OR end_line!=?4)")
                .map_err(|e| e.to_string())?
                .execute(params![&bid, i as i64, b.start_line as i64, b.end_line as i64])
                .map_err(|e| e.to_string())?;
            tx.prepare_cached(
                "UPDATE knowledge_edges SET start_line=?2 WHERE source_block=?1 AND start_line!=?2",
            )
            .map_err(|e| e.to_string())?
            .execute(params![&bid, b.start_line as i64])
            .map_err(|e| e.to_string())?;
            continue;
        }
        let bid = matched[i]
            .map(|j| old[j].0.clone())
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let bh = blocks::hash(&b.text);
        let heading = &heading_jsons[i];
        tx.prepare_cached(
            "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (?1,?2,?3,?4)",
        )
        .map_err(|e| e.to_string())?
        .execute(params![
            &bid,
            &id,
            &title,
            indexed_block_text(heading, &b.text)
        ])
        .map_err(|e| e.to_string())?;
        let fts_rowid = tx.last_insert_rowid();
        tx.prepare_cached("INSERT INTO knowledge_blocks(id,note_id,anchor,text,kind,heading_path,hash,ordinal,start_line,end_line,fts_rowid) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(id) DO UPDATE SET text=excluded.text,kind=excluded.kind,heading_path=excluded.heading_path,hash=excluded.hash,ordinal=excluded.ordinal,start_line=excluded.start_line,end_line=excluded.end_line,fts_rowid=excluded.fts_rowid,deleted=0,updated_at=unixepoch()")
            .map_err(|e| e.to_string())?
            .execute(params![&bid, &id, &b.anchor, &b.text, &b.kind, heading, bh, i as i64, b.start_line as i64, b.end_line as i64, fts_rowid])
            .map_err(|e| e.to_string())?;
        if b.kind != "code" {
            for link in blocks::wiki_links(&b.text) {
                let target = if link.target.is_empty() {
                    title.as_str()
                } else {
                    link.target.as_str()
                };
                tx.prepare_cached("INSERT OR IGNORE INTO knowledge_edges(source,source_block,target_ref,target_anchor,start_line) VALUES (?1,?2,?3,?4,?5)")
                    .map_err(|e| e.to_string())?
                    .execute(params![&id, &bid, target, &link.anchor, b.start_line as i64])
                    .map_err(|e| e.to_string())?;
                let target_key = link_target_key(target);
                tx.prepare_cached("INSERT OR IGNORE INTO knowledge_edge_targets(source_block,target_ref,source,target_key) VALUES (?1,?2,?3,?4)")
                    .map_err(|e| e.to_string())?
                    .execute(params![&bid, target, &id, target_key])
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    if !new_id {
        tx.prepare_cached("UPDATE knowledge_blocks SET source_id=NULL,source_page=NULL,source_bbox=NULL WHERE note_id=?1 AND id IN (SELECT p.block_id FROM document_block_sources p WHERE p.content_hash!=knowledge_blocks.hash)")
            .map_err(|e| e.to_string())?
            .execute([&id])
            .map_err(|e| e.to_string())?;
    }
    if parsed.is_empty() {
        tx.prepare_cached(
            "INSERT INTO knowledge_fts(block_id,note_id,title,text) VALUES (NULL,?1,?2,'')",
        )
        .map_err(|e| e.to_string())?
        .execute(params![&id, &title])
        .map_err(|e| e.to_string())?;
        tx.prepare_cached("UPDATE knowledge_notes SET empty_fts_rowid=?2 WHERE id=?1")
            .map_err(|e| e.to_string())?
            .execute(params![&id, tx.last_insert_rowid()])
            .map_err(|e| e.to_string())?;
    }
    // Keep tags live in the same sync transaction so batch/index callers get a
    // single metadata refresh with aliases, tags and anchors together. Legacy
    // `notes` rows are required by the tags FK; schema-only fixtures skip this.
    let mut tags_synced = false;
    if table_exists(tx, "tags") && table_exists(tx, "notes") {
        let notes_row_exists: bool = {
            let mut stmt = tx
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)")
                .map_err(|e| e.to_string())?;
            stmt.query_row([path], |r| r.get(0)).unwrap_or(false)
        };
        tags_synced = notes_row_exists;
        if tags_synced {
            crate::db::sync_note_tags_in_tx(tx, path, content)?;
        }
    }
    // Syncing the tags refreshed the metadata row already.
    if !tags_synced {
        refresh_meta_fts(&tx, path)?;
    }
    // Added, revived or retitled: topic counts and lists change.
    if title_changed {
        crate::db::bump_tag_generation(tx)?;
    }
    bump_vault_revision(tx, vault_id)?;
    crate::db::note_graph_changed();
    Ok((id, true))
}
// Record invalidation in the same transaction as a path mutation so snapshots
// cannot observe the new path with an old revision/event sequence.
pub(crate) fn record_path_change(c: &Connection, path: &str, kind: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let vaults: Vec<String> = {
        let mut stmt = c
            .prepare_cached("SELECT vault_id FROM knowledge_notes WHERE path=?1 AND deleted=0")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&path], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    for vault_id in &vaults {
        bump_vault_revision(c, vault_id)?;
    }
    // Every caller removes or moves the note.
    if !vaults.is_empty() {
        crate::db::bump_tag_generation(c)?;
    }
    c.execute("INSERT INTO knowledge_events(vault_id,kind,entity_id) SELECT vault_id,?2,id FROM knowledge_notes WHERE path=?1 AND deleted=0", params![path,kind]).map_err(|e|e.to_string())?;
    Ok(())
}
/// The newest event of the note at `?1`, among the last few: the caller has
/// just written it. No index leads from a note to its events, and searching all
/// of them took as long as the vault is large.
pub(crate) const LATEST_PATH_EVENT_SQL: &str = "SELECT e.sequence,e.vault_id,e.kind,e.entity_id
     FROM (SELECT sequence,vault_id,kind,entity_id FROM knowledge_events
           ORDER BY sequence DESC LIMIT 200) e
     CROSS JOIN knowledge_notes n ON n.id=e.entity_id
     WHERE n.path=?1 ORDER BY e.sequence DESC LIMIT 1";
pub fn publish_path_change(
    app: &tauri::AppHandle,
    c: &Connection,
    path: &str,
) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let event = c.query_row(LATEST_PATH_EVENT_SQL, [&path], |r| Ok(RuntimeEvent {sequence:r.get(0)?,vault_id:r.get(1)?,kind:r.get(2)?,entity_id:r.get(3)?})).optional().map_err(|e| e.to_string())?;
    if let Some(event) = event {
        app.emit("knowledge-event", event)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
const DELETE_NOTE_EDGE_TARGETS_SQL: &str = "DELETE FROM knowledge_edge_targets
     WHERE source_block IN (SELECT id FROM knowledge_blocks WHERE note_id=?1)";
const DELETE_NOTE_BLOCK_EDGES_SQL: &str = "DELETE FROM knowledge_edges
     WHERE source_block IN (SELECT id FROM knowledge_blocks WHERE note_id=?1)";
const DELETE_NOTE_SOURCE_EDGES_SQL: &str = "DELETE FROM knowledge_edges WHERE source IN (?1,?2)";
const DELETE_PATH_EDGE_TARGETS_SQL: &str = "DELETE FROM knowledge_edge_targets
     WHERE (source_block,target_ref) IN (SELECT source_block,target_ref FROM knowledge_edges
       WHERE target_ref=?1 COLLATE NOCASE AND target_ref=?1)";
const DELETE_PATH_EDGES_SQL: &str =
    "DELETE FROM knowledge_edges WHERE target_ref=?1 COLLATE NOCASE AND target_ref=?1";

/// Removes a note's own edges and their derived rows. Call before its blocks go.
pub(crate) fn delete_note_edges(conn: &Connection, note_id: &str, path: &str) -> Result<(), String> {
    for sql in [DELETE_NOTE_EDGE_TARGETS_SQL, DELETE_NOTE_BLOCK_EDGES_SQL] {
        conn.prepare_cached(sql)
            .and_then(|mut stmt| stmt.execute([note_id]))
            .map_err(|e| e.to_string())?;
    }
    conn.prepare_cached(DELETE_NOTE_SOURCE_EDGES_SQL)
        .and_then(|mut stmt| stmt.execute(params![note_id, path]))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Removes edges that point at a stale path spelling.
pub(crate) fn delete_edges_targeting(conn: &Connection, path: &str) -> Result<(), String> {
    for sql in [DELETE_PATH_EDGE_TARGETS_SQL, DELETE_PATH_EDGES_SQL] {
        conn.prepare_cached(sql)
            .and_then(|mut stmt| stmt.execute([path]))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn move_path(conn: &Connection, old: &str, new: &str) -> Result<(), String> {
    let old = crate::path_util::path_id(Path::new(old));
    let new = crate::path_util::path_id(Path::new(new));
    let tx = crate::db::begin_immediate(conn)?;
    record_path_change(&tx, &old, "note_moved")?;
    crate::topics::mark(&tx, &old);
    crate::topics::mark(&tx, &new);
    tx.execute(
        "UPDATE knowledge_notes SET path=?1,revision=revision+1,updated_at=unixepoch() WHERE path=?2",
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
    let _ = tx.execute(
        "UPDATE resolved_graph_edges SET source=?1 WHERE source=?2",
        params![new, old],
    );
    let _ = tx.execute(
        "UPDATE resolved_graph_edges SET target=?1 WHERE target=?2",
        params![new, old],
    );
    tx.commit().map_err(|e| e.to_string())?;
    refresh_meta_fts(conn, &new)?;
    crate::db::note_graph_changed();
    Ok(())
}
pub fn remove(conn: &Connection, path: &str) -> Result<(), String> {
    let tx = crate::db::begin_immediate(conn)?;
    remove_in_tx(&tx, path)?;
    tx.commit().map_err(|e| e.to_string())?;
    crate::db::note_graph_changed();
    Ok(())
}

/// Marks a note deleted inside the caller's transaction. Shared by `remove`
/// and batched writers (watcher batches) so SQL is not duplicated.
pub(crate) fn remove_in_tx(conn: &Connection, path: &str) -> Result<(), String> {
    let path = crate::path_util::path_id(Path::new(path));
    let path = path.as_str();
    record_path_change(conn, path, "note_deleted")?;
    crate::topics::mark(conn, path);
    let note: Option<(String, String)> = conn
        .prepare_cached("SELECT id,vault_id FROM knowledge_notes WHERE path=?1 LIMIT 1")
        .map_err(|e| e.to_string())?
        .query_row([path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((id, vault_id)) = note.as_ref() {
        delete_note_fts_rows(conn, id)?;
        delete_note_edges(conn, id, path)?;
        conn.prepare_cached("DELETE FROM block_vectors_i8 WHERE note_id=?1 OR note_id=?2")
            .map_err(|e| e.to_string())?
            .execute(params![id, path])
            .map_err(|e| e.to_string())?;
        conn.prepare_cached("DELETE FROM graph_node_degree WHERE vault_id=?1 AND (note_id=?2 OR note_id=?3)")
            .map_err(|e| e.to_string())?
            .execute(params![vault_id, id, path])
            .map_err(|e| e.to_string())?;
        conn.prepare_cached("DELETE FROM knowledge_chunk_blocks WHERE note_id=?1")
            .map_err(|e| e.to_string())?
            .execute([id])
            .map_err(|e| e.to_string())?;
    }
    conn.prepare_cached(
        "UPDATE knowledge_notes SET deleted=1,empty_fts_rowid=NULL,revision=revision+1,updated_at=unixepoch() WHERE path=?1 AND deleted=0",
    )
    .map_err(|e| e.to_string())?
    .execute([path])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Applies `apply` to every item under the mutation lock, a slice at a time,
/// each slice in one write transaction that `finish` closes. A repair stopped
/// part-way is taken up again by the next pass, which finds what is left.
fn in_write_slices<T>(
    conn: &Connection,
    items: Vec<T>,
    mut apply: impl FnMut(&Connection, &T) -> Result<(), String>,
    mut finish: impl FnMut(&Connection) -> Result<(), String>,
) -> Result<(), String> {
    let mut items = items.iter().peekable();
    while items.peek().is_some() {
        let _guard = operations::lock_batch()?;
        let started = std::time::Instant::now();
        let tx = crate::db::begin_immediate(conn)?;
        tx.execute_batch("PRAGMA defer_foreign_keys=ON")
            .map_err(|e| e.to_string())?;
        for item in items.by_ref() {
            apply(&tx, item)?;
            if started.elapsed() >= operations::BATCH_SLICE {
                break;
            }
        }
        finish(&tx)?;
        tx.commit().map_err(|e| e.to_string())?;
    }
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

    let repaired = stale.len();
    let apply = |tx: &Connection, (id, path): &(String, String)| -> Result<(), String> {
        crate::topics::mark(tx, path);
        // Knowledge tables keyed by the note UUID and/or path.
        tx.execute(
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1 OR note_id=?2",
            params![id, path],
        )
        .map_err(|e| e.to_string())?;
        delete_note_fts_rows(tx, id)?;
        delete_note_edges(tx, id, path)?;
        delete_edges_targeting(tx, path)?;
        tx.execute(
            "DELETE FROM block_vectors_i8 WHERE note_id=?1 OR note_id=?2",
            params![id, path],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM graph_node_degree WHERE vault_id=?1 AND (note_id=?2 OR note_id=?3)",
            params![vault_id, id, path],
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
        Ok(())
    };
    in_write_slices(conn, stale, apply, |tx| crate::db::bump_tag_generation(tx))?;
    crate::db::note_graph_changed();
    Ok(repaired)
}

fn rekey_legacy_path(tx: &Connection, old: &str, new: &str) -> Result<(), String> {
    crate::topics::mark(tx, old);
    crate::topics::mark(tx, new);
    for (table, column) in [
        ("knowledge_embedding_provenance", "path"),
        ("notes", "id"),
        ("notes", "path"),
        ("aliases", "note_id"),
        ("tags", "note_id"),
        ("embeddings", "note_id"),
        ("block_embeddings", "note_id"),
        ("block_vectors_i8", "note_id"),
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
    crate::topics::mark(tx, old);
    crate::topics::mark(tx, new);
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
    delete_note_edges(tx, old_id, old)?;
    for sql in [
        "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1",
        "DELETE FROM block_vectors_i8 WHERE note_id=?1 OR note_id=?2",
        "DELETE FROM knowledge_blocks WHERE note_id=?1",
    ] {
        if sql.contains("?2") {
            tx.execute(sql, params![old_id, old]).map_err(|e| e.to_string())?;
        } else {
            tx.execute(sql, [old_id]).map_err(|e| e.to_string())?;
        }
    }
    delete_note_fts_rows(tx, old_id)?;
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
    // Rewrites come first: an entry without a new spelling is to be dropped.
    let changes: Vec<(String, String, Option<String>)> = rewrites
        .into_iter()
        .map(|(id, old, new)| (id, old, Some(new)))
        .chain(unresolved.into_iter().map(|(id, path)| (id, path, None)))
        .collect();
    let count = changes.len();
    let apply = |tx: &Connection,
                 (id, path, new): &(String, String, Option<String>)|
     -> Result<(), String> {
        if let Some(new) = new {
            let old = path;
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
                    rekey_legacy_path(tx, old, new)?;
                    let _ = refresh_meta_fts(tx, new);
                }
                Some(other) if other == *id => {}
                Some(_) => {
                    merge_duplicate_note(tx, id, old, new)?;
                    let _ = refresh_meta_fts(tx, new);
                }
            }
            return Ok(());
        }
        crate::topics::mark(tx, path);
        // Rows still pointing at an unmounted drive or dead symlink belong to this
        // vault but can no longer be resolved; drop them so they don't linger as
        // duplicate graph ghosts beside the canonical rows the reindex creates.
        delete_note_fts_rows(tx, id)?;
        delete_note_edges(tx, id, path)?;
        delete_edges_targeting(tx, path)?;
        for sql in [
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1 OR note_id=?2",
            "DELETE FROM block_vectors_i8 WHERE note_id=?1 OR note_id=?2",
            "DELETE FROM graph_node_degree WHERE vault_id=?1 AND (note_id=?2 OR note_id=?3)",
            "DELETE FROM knowledge_blocks WHERE note_id=?1",
        ] {
            let binds: Vec<&dyn rusqlite::ToSql> = match sql {
                s if s.contains("?3") => vec![&vault_id, id, path],
                s if s.contains("?2") => vec![id, path],
                _ => vec![id],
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
        Ok(())
    };
    in_write_slices(conn, changes, apply, |tx| {
        crate::db::bump_tag_generation(tx)?;
        bump_vault_revision(tx, vault_id)
    })?;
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
pub async fn knowledge_snapshot(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    crate::offload::read(move || knowledge_snapshot_blocking(app)).await
}

fn knowledge_snapshot_blocking(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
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

    #[test]
    fn sync_keeps_tags_and_a_single_metadata_row_current_for_existing_notes() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = vault(c, Path::new("/vault")).unwrap();
        let path = "/vault/Bio/a.md";
        crate::db::upsert_note(c, path, "a", path, &["Alias".to_string()]).unwrap();
        let content = "---\ntags: [physics]\n---\nBody @math and @Physics\n";
        let (id, changed) = sync(c, &v, path, content).unwrap();
        assert!(changed);
        let tags: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name")
                .unwrap();
            let rows = stmt.query_map([path], |r| r.get::<_, String>(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(tags, vec!["math".to_string(), "physics".to_string()]);
        let meta: String = c
            .query_row(
                "SELECT f.text FROM knowledge_fts f
                 JOIN knowledge_note_meta m ON m.fts_rowid=f.rowid
                 WHERE m.note_id=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        for expected in ["Alias", "physics", "math", "Bio"] {
            assert!(meta.contains(expected), "meta missing {expected}: {meta}");
        }
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM knowledge_fts WHERE note_id=?1 AND block_id='__meta__'",
                [&id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
            1
        );
        // Re-syncing unchanged content is a no-op and does not duplicate meta.
        let (same, changed) = sync(c, &v, path, content).unwrap();
        assert_eq!(same, id);
        assert!(!changed);
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM knowledge_fts WHERE block_id='__meta__'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn link_target_key_is_the_last_segment_without_md_in_ascii_lowercase() {
        for reference in ["Note", "note", "[x]/Note", "folder/Note", "a\\b\\Note.md", " Note.MD "] {
            assert_eq!(link_target_key(reference), "note", "{reference}");
        }
        // NOCASE folds ASCII only, so non-ASCII letters keep their case.
        assert_eq!(link_target_key("dir/Été.md"), "Été");
        assert_eq!(link_target_key("md"), "md");
    }

    #[test]
    fn sync_stores_the_link_key_of_the_last_segment() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        sync(&c, &v, "/vault/a.md", "[[folder/Note]] and [[Other.md]]").unwrap();
        let mut stmt = c
            .prepare("SELECT target_key FROM knowledge_edge_targets ORDER BY target_key")
            .unwrap();
        let keys: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(keys, vec!["note".to_string(), "other".to_string()]);
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// What an older Prism does: writes edges and the revision only.
    fn older_prism_write(c: &Connection, vault_id: &str) {
        c.execute_batch(
            "DELETE FROM knowledge_edges WHERE target_ref='One';
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line)
               SELECT note_id,id,'folder/Three.md',1 FROM knowledge_blocks LIMIT 1;",
        )
        .unwrap();
        c.execute(
            "UPDATE knowledge_vaults SET revision=revision+1 WHERE id=?1",
            [vault_id],
        )
        .unwrap();
    }

    #[test]
    fn edge_targets_backfill_covers_existing_vaults_and_resumes() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        sync(&c, &v, "/vault/a.md", "[[One]] [[Two]]").unwrap();
        // An existing database: edges without derived rows or stamps.
        c.execute_batch("DELETE FROM knowledge_edge_targets; DELETE FROM maintenance_state;")
            .unwrap();
        assert!(derived_data_stale(&c, &v));
        assert!(!edge_targets_ready(&c, &v));
        let mut batches = 0;
        schema::run_edge_targets(&c, &v, 1, || { batches += 1; batches <= 1 }, |_| {}).unwrap();
        assert!(!edge_targets_ready(&c, &v), "interrupted run is not ready");
        assert_eq!(count(&c, "SELECT count(*) FROM knowledge_edge_targets"), 1);
        let mut events = Vec::new();
        schema::run_edge_targets(&c, &v, 1, || true, |p| events.push(p)).unwrap();
        assert!(edge_targets_ready(&c, &v));
        assert!(!derived_data_stale(&c, &v));
        assert_eq!(count(&c, "SELECT count(*) FROM knowledge_edge_targets"), 2);
        assert_eq!(events.last().unwrap().state, "done");
        assert_eq!(events.last().unwrap().stage, "edge_targets");
    }

    #[test]
    fn writes_by_an_older_prism_are_detected_and_repaired_even_after_our_own_save() {
        let c = setup();
        let v = vault(&c, Path::new("/vault")).unwrap();
        assert!(derived_data_stale(&c, &v), "never written by this build");
        sync(&c, &v, "/vault/a.md", "[[One]] [[Two]]").unwrap();
        assert!(!derived_data_stale(&c, &v));
        schema::run_edge_targets(&c, &v, 10, || true, |_| {}).unwrap();
        older_prism_write(&c, &v);
        assert!(derived_data_stale(&c, &v));
        assert!(!edge_targets_ready(&c, &v));
        // Our own save afterwards must not hide the foreign write.
        sync(&c, &v, "/vault/b.md", "unrelated").unwrap();
        assert!(derived_data_stale(&c, &v));
        schema::run_edge_targets(&c, &v, 10, || true, |_| {}).unwrap();
        assert!(edge_targets_ready(&c, &v));
        let mut stmt = c
            .prepare("SELECT target_key FROM knowledge_edge_targets ORDER BY target_key")
            .unwrap();
        let keys: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(keys, vec!["three".to_string(), "two".to_string()]);
    }

    #[test]
    fn note_edge_cleanup_seeks_instead_of_scanning() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let note_and_path: [&dyn rusqlite::ToSql; 2] = [&"id", &"/vault/a.md"];
        let note: [&dyn rusqlite::ToSql; 1] = [&"id"];
        let path: [&dyn rusqlite::ToSql; 1] = [&"/vault/a.md"];
        for (sql, values) in [
            (DELETE_NOTE_EDGE_TARGETS_SQL, &note[..]),
            (DELETE_NOTE_BLOCK_EDGES_SQL, &note[..]),
            (DELETE_NOTE_SOURCE_EDGES_SQL, &note_and_path[..]),
            (DELETE_PATH_EDGE_TARGETS_SQL, &path[..]),
            (DELETE_PATH_EDGES_SQL, &path[..]),
        ] {
            let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let plan: Vec<String> = stmt
                .query_map(values, |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let plan = plan.join("\n");
            assert!(!plan.contains("SCAN knowledge_"), "{sql}: {plan}");
        }
    }
}

pub fn dictionary(conn: &Connection, vault_id: &str) -> Result<Vec<(String, String)>, String> {
    let mut stmt=conn.prepare("SELECT path,title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 UNION SELECT a.note_id,a.alias FROM aliases a JOIN knowledge_notes n ON n.path=a.note_id WHERE n.vault_id=?1 AND n.deleted=0 ORDER BY 2").map_err(|e|e.to_string())?;
    let rows = stmt
        .query_map([vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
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
pub async fn get_knowledge_blocks(
    app: tauri::AppHandle,
    note_id: String,
    offset: usize,
    limit: usize,
) -> Result<Vec<KnowledgeBlock>, String> {
    crate::offload::read(move || get_knowledge_blocks_blocking(app, note_id, offset, limit)).await
}

fn get_knowledge_blocks_blocking(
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
        assert_eq!(
            root,
            crate::path_util::path_id(Path::new("C:/Vaults/Research"))
        );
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
mod repair_slice_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const ROWS: usize = 3000;

    /// Runs `repair` over `ROWS` notes stored under `prefix` and checks that the
    /// mutation lock was free while only some of them were repaired.
    fn repairs_in_slices(prefix: &str, repair: fn(&Connection, &str, &Path) -> usize) {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
        let db_path = data.path().join("prism.db");
        let database = crate::db::Database::open(&db_path).unwrap();
        let reader = crate::db::Database::open(&db_path).unwrap();
        let vault_id = vault(&database.conn, &root).unwrap();
        database.conn.execute_batch("BEGIN").unwrap();
        for i in 0..ROWS {
            database
                .conn
                .execute(
                    "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,'n','h')",
                    params![format!("k{i:05}"), vault_id, format!("{prefix}n{i:05}.md")],
                )
                .unwrap();
        }
        database.conn.execute_batch("COMMIT").unwrap();
        let left = || -> usize {
            reader
                .conn
                .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r.get(0))
                .unwrap()
        };
        let done = AtomicBool::new(false);
        let mut half_done = false;
        std::thread::scope(|threads| {
            let (done_, vault_id_, root_) = (&done, &vault_id, &root);
            let worker = threads.spawn(move || {
                let repaired = repair(&database.conn, vault_id_, root_);
                done_.store(true, Ordering::SeqCst);
                repaired
            });
            while !done.load(Ordering::SeqCst) {
                let guard = operations::lock().unwrap();
                let count = left();
                half_done |= count > 0 && count < ROWS;
                drop(guard);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(worker.join().unwrap(), ROWS);
        });
        assert_eq!(left(), 0);
        assert!(half_done, "the lock was never free while the repair was half done");
    }

    #[test]
    fn old_path_spellings_are_removed_in_slices_that_let_saves_in() {
        repairs_in_slices("/vault//", |conn, vault_id, _| {
            reconcile_paths(conn, vault_id).unwrap()
        });
    }

    #[test]
    fn unreachable_notes_are_dropped_in_slices_that_let_saves_in() {
        repairs_in_slices("/no-such-drive/", |conn, vault_id, root| {
            reconcile_vault_aliases(conn, vault_id, root).unwrap()
        });
    }
}

#[cfg(test)]
mod tag_reconcile_tests {
    use super::*;

    #[test]
    fn an_unreachable_stored_root_cannot_stall_opening_another_vault() {
        use std::time::{Duration, Instant};
        let database = crate::db::Database::open(":memory:").unwrap();
        let c = &database.conn;
        for (id, root) in [("dead", "/mnt/dead"), ("alias", "/mnt/alias")] {
            c.execute("INSERT INTO knowledge_vaults(id,root) VALUES (?1,?2)", params![id, root])
                .unwrap();
        }
        let resolve = |stored: &Path| {
            if stored.ends_with("dead") {
                std::thread::sleep(Duration::from_secs(20));
            }
            stored.ends_with("alias").then(|| PathBuf::from("/data/notes"))
        };
        let started = Instant::now();
        // The reachable alias still matches; the dead drive is waited for briefly.
        let found = find_vault_alias(c, Path::new("/data/notes"), resolve, Duration::from_millis(300));
        assert_eq!(found.unwrap().as_deref(), Some("alias"));
        let missing = find_vault_alias(c, Path::new("/data/other"), resolve, Duration::from_millis(300));
        assert_eq!(missing.unwrap(), None);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        // A plain string match never touches a drive.
        let direct = find_vault_alias(c, Path::new("/mnt/dead"), |_| panic!("resolved"), Duration::ZERO);
        assert_eq!(direct.unwrap(), None);
    }

    #[test]
    fn preparing_activation_reads_no_note_and_the_tag_pass_runs_separately() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
        let note = root.join("a.md");
        std::fs::write(&note, "---\ntags: [legacy]\n---\nbody").unwrap();
        let database = crate::db::Database::open(":memory:").unwrap();
        let c = &database.conn;
        let id = vault(c, &root).unwrap();
        let path = crate::path_util::path_id(&note);
        c.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision) VALUES ('n',?1,?2,'a','h',1)",
            params![id, path],
        )
        .unwrap();
        let tags = || -> i64 { c.query_row("SELECT count(*) FROM tags", [], |r| r.get(0)).unwrap() };
        let stamped = || -> i64 {
            c.query_row(
                "SELECT COALESCE(tags_reconciled_v1,0) FROM knowledge_vaults WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let (scope, needs_tag_pass) = prepare_activation(c, root.clone(), None).unwrap();
        assert_eq!(scope.vault_id, id);
        assert!(needs_tag_pass);
        assert_eq!((tags(), stamped()), (0, 0));
        // Stopped early (the user left): not stamped, so it runs again.
        reconcile_legacy_tags(c, &id, || false).unwrap();
        assert_eq!((tags(), stamped()), (0, 0));
        reconcile_legacy_tags(c, &id, || true).unwrap();
        assert_eq!((tags(), stamped()), (1, 1));
        assert!(!prepare_activation(c, root, None).unwrap().1);
    }

    #[test]
    fn late_work_and_late_open_requests_cannot_bring_back_an_old_vault() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let runtime = KnowledgeRuntime::default();
        let scope = |root: &Path, generation: &str| Scope {
            vault_id: generation.into(),
            root: root.to_path_buf(),
            generation: generation.into(),
        };
        let first_a = scope(&a, "1");
        *runtime.active.lock().unwrap() = Some(scope(&b, "2"));
        assert!(runtime.scope_for(&a).err().unwrap().starts_with("VAULT_CHANGED:"));
        assert!(!runtime.is_current(&first_a));
        assert_eq!(runtime.scope_for(&b).unwrap().generation, "2");
        // A -> B -> A: the last request wins whatever order they arrive in.
        let third = runtime.request_open(Some(30));
        let second = runtime.request_open(Some(20));
        assert_eq!(runtime.latest_open(), third);
        assert_ne!(runtime.latest_open(), second);
    }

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

    /// Every tag and alias shape the parsers know, and some they reject.
    const TAG_CASES: &[(&str, &str)] = &[
        ("inline.md", "Body @Physics, (@research) [@list] @a/b @x-y_z @Case @case @CASE mail@host.com\n"),
        ("list.md", "---\ntags:\n  - Alpha\n  - '#Beta'\n  - '@Gamma'\n  - nested/child/leaf\n  - alpha\n  - 7\n---\n@Alpha @delta\n"),
        ("inline-list.md", "---\ntags: [one, \"two words\", three]\naliases: [First, Second, First, ' ']\n---\n"),
        ("scalar.md", "---\ntags: solo, duo\nalias: Single\n---\nbody\n"),
        ("broken yaml.md", "---\ntags: [raw, fallback]\nbad: : :\n---\n@kept\n"),
        ("unclosed.md", "---\ntags: [never]\n@inline\n"),
        ("crlf.md", "---\r\ntags:\r\n  - windows\r\naliases:\r\n  - CR LF\r\n---\r\n@after\r\n"),
        ("bom.md", "\u{feff}---\ntags: [marked]\naliases: [Bommed]\n---\nbody @tail\n"),
        ("code.md", "`@inline_code`\n\n```\n@fenced\n```\n<style>\n@media x {}\n</style>\nhttps://x.example/@handle \"@quoted\" [a](@dest) @keyframes @real\n"),
        ("unicode.md", "---\ntags: [ünïcode, தமிழ்]\naliases: [Ölly]\n---\n"),
        ("same alias a.md", "---\naliases: [Shared]\n---\n"),
        ("same alias b.md", "---\naliases: [Shared]\n---\n"),
        ("twin 1.md", "twin @t"),
        ("twin 2.md", "twin @t"),
        ("empty.md", ""),
        ("100%/a_b/deep_.md", "@deep"),
        ("UPPER.MD", "@upper"),
        ("long.markdown", "@markdown"),
        (".hidden/skipped.md", "@hidden"),
    ];

    fn write_tag_cases(root: &Path) {
        for (rel, text) in TAG_CASES {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::write(root.join("binary.md"), [0xff, 0xfe, b'@', b'n', b'o']).unwrap();
    }

    fn index_new_vault(root: &Path) -> (crate::db::Database, Scope) {
        let database = crate::db::Database::open(":memory:").unwrap();
        let scope = Scope {
            vault_id: vault(&database.conn, root).unwrap(),
            root: root.to_path_buf(),
            generation: "g".into(),
        };
        crate::engine::indexer::index_vault_with_conn(root, &database.conn, &scope, None).unwrap();
        (database, scope)
    }

    fn tag_rows(c: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for sql in [
            "SELECT 'tag '||quote(note_id)||quote(tag_name) FROM tags",
            "SELECT 'alias '||quote(note_id)||quote(alias) FROM aliases",
            "SELECT 'note '||quote(id)||quote(title)||quote(path) FROM notes",
            "SELECT 'meta '||quote(k.path)||quote(f.text) FROM knowledge_note_meta m
               JOIN knowledge_notes k ON k.id=m.note_id
               JOIN knowledge_fts f ON f.rowid=m.fts_rowid",
        ] {
            let mut stmt = c.prepare(sql).unwrap();
            let mut rows: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            rows.sort();
            out.extend(rows);
        }
        out
    }

    /// What lets a vault indexed from nothing skip the legacy tag pass.
    #[test]
    fn the_tag_pass_changes_no_row_of_an_indexed_vault() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
        write_tag_cases(&root);
        let (database, scope) = index_new_vault(&root);
        let indexed = tag_rows(&database.conn);
        assert!(indexed.iter().any(|row| row.contains("fallback")), "{indexed:?}");
        assert!(indexed.iter().any(|row| row.contains("Shared")));
        reconcile_tags(&database.conn, &scope.vault_id).unwrap();
        assert_eq!(tag_rows(&database.conn), indexed);
    }
}

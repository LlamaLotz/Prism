use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

pub mod chat;
pub mod history;
pub(crate) mod pool;

use crate::linker::LinkMention;

pub const DB_FILENAME: &str = "prism_vault.db";

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct BacklinkInfo {
    pub source_path: String,
    pub source_title: String,
    /// 1-based start line of the matched mention in the source note.
    pub start_line: i64,
    /// 1-based end line of the matched mention in the source note.
    pub end_line: i64,
    pub matched_text: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodeMeta {
    pub id: String,
    pub title: String,
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_count: Option<usize>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphLinkMeta {
    pub source: String,
    pub target: String,
}

/// Lightweight, content-free snapshot of the knowledge graph, served from
/// SQLite so the force-graph never needs the full vault contents in React.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GraphPayload {
    #[serde(default)]
    pub version: u64,
    pub nodes: Vec<GraphNodeMeta>,
    pub links: Vec<GraphLinkMeta>,
}

static GRAPH_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Advances the process-wide monotonic graph structural version.
pub fn note_graph_changed() -> u64 {
    GRAPH_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Seeds the monotonic graph version from persisted vault revisions and
/// returns the current value. Never decreases the counter.
pub fn current_graph_version(conn: Option<&Connection>) -> u64 {
    if let Some(conn) = conn {
        let revision: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(revision),0) FROM knowledge_vaults",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
            .max(0);
        let revision = revision as u64;
        let mut current = GRAPH_VERSION.load(std::sync::atomic::Ordering::SeqCst);
        while revision > current {
            match GRAPH_VERSION.compare_exchange(
                current,
                revision,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => {
                    if actual <= current {
                        break;
                    }
                    current = actual;
                }
            }
        }
    }
    GRAPH_VERSION.load(std::sync::atomic::Ordering::SeqCst)
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct SemanticMatch {
    pub note_id: String,
    pub score: f32,
    /// The candidate block that best matched the active note's query units —
    /// i.e. *why* the note was suggested (None when the candidate has no
    /// block-level embeddings to point at).
    pub matched_text: Option<String>,
    pub matched_block_id: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct BlockEmbedding {
    pub note_id: String,
    pub block_id: String,
    pub text: String,
    pub score: f32,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct DeniedLink {
    pub kind: String,
    pub target: String,
    pub matched_text: Option<String>,
}

/// Legacy wrapper kept for LinkerEngine compatibility.
/// Opens a connection at an explicit path and ensures the schema exists.
pub struct Database {
    pub conn: Connection,
}

/// Database paths whose schema has already been created/migrated in this
/// process. Opening an already-initialized database only applies per-connection
/// pragmas — never DDL — so background polls and job checks don't compete for
/// SQLite's schema write lock.
static INITIALIZED_DBS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn initialized_dbs() -> &'static Mutex<HashSet<PathBuf>> {
    INITIALIZED_DBS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Clears the process-wide initialization cache (tests only).
#[cfg(test)]
pub(crate) fn reset_db_init_cache_for_test() {
    if let Some(initialized) = INITIALIZED_DBS.get() {
        if let Ok(mut initialized) = initialized.lock() {
            initialized.clear();
        }
    }
}

fn db_cache_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) {
        if let Ok(parent) = std::fs::canonicalize(parent) {
            return parent.join(name);
        }
    }
    absolute
}

/// Lightweight per-connection settings. Safe to run on every open and does not
/// touch the schema or take a schema write lock.
fn configure_connection(conn: &Connection) -> Result<(), String> {
    set_busy_timeout(conn)?;
    // Modest per-connection cache: app commands open many short-lived
    // connections and must not reserve a large cache each. mmap is shared by
    // the OS and capped at 128 MiB (contract limit is 256 MiB).
    conn.execute_batch(
        "PRAGMA synchronous=NORMAL;
         PRAGMA foreign_keys=ON;
         PRAGMA cache_size=-4096;
         PRAGMA mmap_size=134217728;
         PRAGMA journal_size_limit=67108864;",
    )
    .map_err(|e| e.to_string())?;
    // A commit past 1000 logged pages copies them all into the database. While
    // bulk work writes, that would be its pages, in the middle of a save.
    if crate::engine::indexer::bulk_writes_running() {
        conn.execute_batch("PRAGMA wal_autocheckpoint=16000")
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Page cache of a connection that does bulk work over a whole vault, in KiB.
const BULK_CACHE_KIB: i64 = 128 * 1024;

/// A larger page and statement cache, and fewer automatic checkpoints, while one
/// connection works through many notes. All are given back when dropped.
pub(crate) struct BulkCache<'a> {
    conn: &'a rusqlite::Connection,
    previous: i64,
}

impl<'a> BulkCache<'a> {
    pub(crate) fn new(conn: &'a rusqlite::Connection) -> Result<Self, String> {
        let previous = conn
            .query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())?;
        // Each automatic checkpoint syncs the database, so not every 4 MB.
        conn.execute_batch(&format!(
            "PRAGMA cache_size=-{BULK_CACHE_KIB}; PRAGMA wal_autocheckpoint=4000;"
        ))
            .map_err(|e| e.to_string())?;
        conn.set_prepared_statement_cache_capacity(128);
        Ok(Self { conn, previous })
    }
}

impl Drop for BulkCache<'_> {
    fn drop(&mut self) {
        self.conn.flush_prepared_statement_cache();
        self.conn.set_prepared_statement_cache_capacity(16);
        let _ = self.conn.execute_batch(&format!(
            "PRAGMA cache_size={}; PRAGMA wal_autocheckpoint=1000; PRAGMA shrink_memory;",
            self.previous
        ));
    }
}

static INDEX_BUILDS: AtomicUsize = AtomicUsize::new(0);
/// Moves whenever a build starts or ends, so a writer that timed out while one
/// finished still retries.
static INDEX_BUILD_EPOCH: AtomicUsize = AtomicUsize::new(0);
pub(crate) const INDEX_BUILD_WAIT: Duration = Duration::from_secs(120);

pub(crate) fn index_building() -> bool {
    INDEX_BUILDS.load(Ordering::SeqCst) > 0
}

/// Held while this process builds an index, which keeps the write lock until it
/// finishes: writers wait up to `INDEX_BUILD_WAIT` instead of failing.
pub(crate) struct IndexBuildGuard(());

impl IndexBuildGuard {
    pub(crate) fn new() -> Self {
        INDEX_BUILDS.fetch_add(1, Ordering::SeqCst);
        INDEX_BUILD_EPOCH.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for IndexBuildGuard {
    fn drop(&mut self) {
        INDEX_BUILDS.fetch_sub(1, Ordering::SeqCst);
        INDEX_BUILD_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
}

/// Replaces the alias rows of a note inside the caller's write transaction.
pub(crate) fn replace_aliases_in_tx(
    conn: &Connection,
    id: &str,
    aliases: &[String],
) -> Result<(), String> {
    conn.prepare_cached("DELETE FROM aliases WHERE note_id = ?1")
        .map_err(|e| e.to_string())?
        .execute(params![id])
        .map_err(|e| e.to_string())?;
    let mut insert = conn
        .prepare_cached("INSERT INTO aliases (alias, note_id) VALUES (?1, ?2)")
        .map_err(|e| e.to_string())?;
    for alias in aliases {
        let alias = alias.trim();
        if alias.is_empty() {
            continue;
        }
        insert
            .execute(params![alias, id])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Starts a write transaction. Retries `SQLITE_BUSY` around an index build, for
/// connections opened with the normal timeout just before it began.
pub(crate) fn begin_immediate(conn: &Connection) -> Result<rusqlite::Transaction<'_>, String> {
    let started = Instant::now();
    loop {
        let epoch = INDEX_BUILD_EPOCH.load(Ordering::SeqCst);
        let error = match rusqlite::Transaction::new_unchecked(
            conn,
            rusqlite::TransactionBehavior::Immediate,
        ) {
            Ok(tx) => return Ok(tx),
            Err(error) => error,
        };
        let building = INDEX_BUILDS.load(Ordering::SeqCst) > 0
            || INDEX_BUILD_EPOCH.load(Ordering::SeqCst) != epoch;
        let busy = error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy);
        if !(busy && building && started.elapsed() < INDEX_BUILD_WAIT) {
            return Err(error.to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Advances the tag generation inside the caller's transaction, so readers see
/// it exactly when they see the change. Called only when tag rows really change
/// or the set or titles of notes do.
pub(crate) fn bump_tag_generation(conn: &Connection) -> Result<(), String> {
    conn.prepare_cached(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES ('','tag_generation','done','1',unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           cursor=CAST(cursor AS INTEGER)+1,updated_at=excluded.updated_at",
    )
    .map_err(|e| e.to_string())?
    .execute([])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Brings a kept connection up to date with the settings that depend on what
/// the process is doing now.
fn refresh_connection(conn: &Connection) -> Result<(), String> {
    set_busy_timeout(conn)?;
    // Not `configure_connection`: setting the cache size again would drop what
    // the connection has read.
    let pages = if crate::engine::indexer::bulk_writes_running() {
        16000
    } else {
        1000
    };
    conn.execute_batch(&format!("PRAGMA wal_autocheckpoint={pages}"))
        .map_err(|e| e.to_string())
}

fn set_busy_timeout(conn: &Connection) -> Result<(), String> {
    let busy_timeout = if INDEX_BUILDS.load(Ordering::SeqCst) > 0 {
        INDEX_BUILD_WAIT
    } else {
        Duration::from_secs(5)
    };
    conn.busy_timeout(busy_timeout).map_err(|e| e.to_string())
}

/// Runs the full first-open setup (WAL mode + schema migrations). Only called
/// once per database path per process (and for in-memory databases).
fn initialize_connection(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("PRAGMA journal_mode=WAL;")
        .map_err(|e| e.to_string())?;
    crate::knowledge::schema::migrate(conn)?;
    migrate_backlinks(conn)?;
    init_schema(conn)
}

fn open_database(path: &Path, create_parent: bool) -> Result<Connection, String> {
    if path == Path::new(":memory:") {
        crate::topics::clear_memory_topic_cache();
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        configure_connection(&conn)?;
        initialize_connection(&conn)?;
        return Ok(conn);
    }

    if create_parent {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
    }

    let key = db_cache_key(path);
    // A deleted/recreated file at the same path is a brand-new database and
    // must run its schema setup again.
    if !path.exists() {
        if let Ok(mut initialized) = initialized_dbs().lock() {
            initialized.remove(&key);
        }
        crate::topics::invalidate_topic_cache();
    }

    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    configure_connection(&conn)?;

    let already_initialized = initialized_dbs()
        .lock()
        .map_err(|_| "Database initialization lock unavailable".to_string())?
        .contains(&key);
    if already_initialized {
        return Ok(conn);
    }

    // Serialize first-open DDL so concurrent readers never collide on schema
    // creation; later opens take the cheap membership-check path above.
    let mut initialized = initialized_dbs()
        .lock()
        .map_err(|_| "Database initialization lock unavailable".to_string())?;
    if !initialized.contains(&key) {
        initialize_connection(&conn)?;
        initialized.insert(key);
    }
    Ok(conn)
}

impl Database {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let conn = open_database(path.as_ref(), true)?;
        Ok(Database { conn })
    }

    pub fn get_note_title(&self, id: &str) -> Result<Option<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT title FROM notes WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map([id], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|e| e.to_string())?)),
            None => Ok(None),
        }
    }

    pub fn update_links(&mut self, source: &str, targets: &[String]) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;

        tx.execute("DELETE FROM links WHERE source = ?", [source])
            .map_err(|e| e.to_string())?;

        for target in targets {
            tx.execute(
                "INSERT INTO links (source, target) VALUES (?, ?)",
                [source, target],
            )
            .map_err(|e| e.to_string())?;
        }

        tx.commit().map_err(|e| e.to_string())
    }
}

/// Resolves the canonical database path inside the app data directory.
pub fn db_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    Ok(data_dir.join(DB_FILENAME))
}

/// Starts background deferred-index maintenance for the active database.
pub(crate) fn start_index_maintenance<A: crate::knowledge::schema::IntoAppHandle>(app: A) {
    crate::knowledge::schema::start_index_maintenance(app);
}

/// Initializes (or connects to) `prism_vault.db` in the app data directory.
pub fn init_db(app_handle: &AppHandle) -> Result<Connection, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    open_database(&data_dir.join(DB_FILENAME), true)
}

/// A connection for a read command the window calls again and again, kept
/// from the last call. See `pool`.
pub(crate) fn read_db(app_handle: &AppHandle) -> Result<pool::Pooled, String> {
    pool::shared().get(&db_path(app_handle)?)
}

/// Strips the trailing SQL batch text that `rusqlite::Connection::execute_batch`
/// appends to DDL error messages (`"... in CREATE TABLE ..."`), leaving only
/// the concise SQLite diagnostic for logs and UI banners.
pub(crate) fn format_ddl_error(err: rusqlite::Error) -> String {
    let msg = err.to_string();
    for (idx, _) in msg.match_indices(" in ") {
        let rest = msg[idx + 4..].trim_start();
        let starts_with_sql = [
            "CREATE", "ALTER", "DROP", "PRAGMA", "INSERT", "UPDATE", "DELETE", "SELECT", "--", "/*",
        ]
        .iter()
        .any(|kw| {
            let Some(prefix) = rest.get(..kw.len()) else {
                return false;
            };
            if !prefix.eq_ignore_ascii_case(kw) {
                return false;
            }
            if *kw == "--" || *kw == "/*" {
                return true;
            }
            matches!(
                rest.as_bytes().get(kw.len()),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'(')
            )
        });
        if starts_with_sql {
            return msg[..idx].trim_end().to_string();
        }
    }
    msg
}

/// Migrates `backlinks` to the current block-aware layout:
///  - The oldest layout (keyed by `source_id`) is dropped and recreated.
///  - Layouts keyed by `target_id` are renamed in place to `target_path` and
///    gain the nullable `target_block_id` column (for block anchors).
/// Edges are repopulated on the next full index, so no data is worth
/// preserving in the legacy `source_id` case.
fn migrate_backlinks(conn: &Connection) -> Result<(), String> {
    // 1. Truly legacy layout: keyed by source_id -> drop, recreate fresh.
    {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info('backlinks') WHERE name = 'source_id'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        if rows.filter_map(Result::ok).next().is_some() {
            conn.execute_batch("DROP TABLE IF EXISTS backlinks;")
                .map_err(format_ddl_error)?;
            return Ok(());
        }
    }

    // 2. Current deployed layout: keyed by target_id -> rename + add column.
    {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info('backlinks') WHERE name = 'target_id'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        if rows.filter_map(Result::ok).next().is_some() {
            conn.execute_batch(
                "ALTER TABLE backlinks RENAME COLUMN target_id TO target_path;
                 ALTER TABLE backlinks ADD COLUMN target_block_id TEXT;",
            )
            .map_err(format_ddl_error)?;
        }
    }

    // 3. Older deployed layout has `matched_text TEXT NOT NULL`, which blocks
    //    storing applied-[[wikilink]] backlinks (those have no matched mention
    //    text — the link is explicit, so `matched_text` is NULL and the UI
    //    renders "Links to this note"). Rebuild the table with a nullable
    //    column; rows carry over unchanged.
    {
        let sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='backlinks'",
                [],
                |row| row.get(0),
            )
            .ok();
        if let Some(sql) = sql {
            if sql.contains("matched_text TEXT NOT NULL") {
                conn.execute_batch(
                    "ALTER TABLE backlinks RENAME TO backlinks_old;
                     CREATE TABLE backlinks (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        source_path TEXT NOT NULL,
                        target_path TEXT NOT NULL,
                        target_block_id TEXT,
                        start_line INTEGER NOT NULL DEFAULT 1,
                        end_line INTEGER NOT NULL DEFAULT 1,
                        matched_text TEXT
                     );
                     INSERT INTO backlinks (id, source_path, target_path, target_block_id, start_line, end_line, matched_text)
                        SELECT id, source_path, target_path, target_block_id, start_line, end_line, matched_text FROM backlinks_old;
                     DROP TABLE backlinks_old;
                     CREATE INDEX IF NOT EXISTS idx_backlinks_target ON backlinks(target_path);
                     CREATE INDEX IF NOT EXISTS idx_backlinks_source ON backlinks(source_path);",
                )
                .map_err(format_ddl_error)?;
            }
        }
    }

    Ok(())
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    let notes_existed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let notes_had_parent_rel = notes_existed && column_shape(conn, "notes", "parent_rel")?.is_some();

    conn.execute_batch(
        r#"
        PRAGMA foreign_keys = ON;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;

        CREATE TABLE IF NOT EXISTS schema_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS notes (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            path TEXT NOT NULL,
            updated_at INTEGER,
            mtime_ns INTEGER,
            size_bytes INTEGER,
            parent_rel TEXT NOT NULL DEFAULT ''
        );

        CREATE TABLE IF NOT EXISTS aliases (
            alias TEXT NOT NULL,
            note_id TEXT NOT NULL,
            FOREIGN KEY(note_id) REFERENCES notes(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_aliases_note ON aliases(note_id);
        CREATE INDEX IF NOT EXISTS idx_aliases_alias_nocase ON aliases(alias COLLATE NOCASE);

        CREATE TABLE IF NOT EXISTS vault_folders (
            vault_root TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            parent_rel TEXT NOT NULL,
            name TEXT NOT NULL,
            direct_folder_count INTEGER NOT NULL DEFAULT 0,
            direct_note_count INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(vault_root, rel_path)
        );
        CREATE INDEX IF NOT EXISTS idx_vault_folders_parent
            ON vault_folders(vault_root, parent_rel, name COLLATE NOCASE);

        CREATE TABLE IF NOT EXISTS vault_relocations (
            id TEXT PRIMARY KEY,
            vault_root TEXT NOT NULL,
            kind TEXT NOT NULL,
            old_rel TEXT NOT NULL,
            new_rel TEXT NOT NULL,
            state TEXT NOT NULL,
            fs_done INTEGER NOT NULL DEFAULT 0,
            total_items INTEGER NOT NULL DEFAULT 1,
            moved_items INTEGER NOT NULL DEFAULT 0,
            error TEXT,
            created_at INTEGER NOT NULL DEFAULT (unixepoch())
        );
        CREATE INDEX IF NOT EXISTS idx_vault_relocations_vault
            ON vault_relocations(vault_root, state);

        -- Deleted folders whose rows are still being removed (see purge.rs).
        CREATE TABLE IF NOT EXISTS purge_queue (
            vault_id TEXT NOT NULL,
            folder INTEGER NOT NULL,
            path TEXT NOT NULL,
            PRIMARY KEY(vault_id, folder, path)
        );

        CREATE TABLE IF NOT EXISTS resolved_graph_edges (
            source TEXT NOT NULL,
            target TEXT NOT NULL,
            PRIMARY KEY(source, target)
        );
        CREATE INDEX IF NOT EXISTS idx_resolved_graph_edges_target
            ON resolved_graph_edges(target);

        -- Link targets still to be resolved again (see resolver.rs).
        CREATE TABLE IF NOT EXISTS resolved_edge_jobs (
            vault_id TEXT NOT NULL, kind INTEGER NOT NULL, value TEXT NOT NULL,
            after TEXT NOT NULL DEFAULT '', gen INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(vault_id, kind, value)
        );

        CREATE TABLE IF NOT EXISTS backlinks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_path TEXT NOT NULL,
            target_path TEXT NOT NULL,
            target_block_id TEXT,
            start_line INTEGER NOT NULL DEFAULT 1,
            end_line INTEGER NOT NULL DEFAULT 1,
            matched_text TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_backlinks_target ON backlinks(target_path);
        CREATE INDEX IF NOT EXISTS idx_backlinks_source ON backlinks(source_path);

        -- Retained for legacy LinkerEngine compatibility
        CREATE TABLE IF NOT EXISTS links (
            source TEXT,
            target TEXT,
            PRIMARY KEY (source, target)
        );

        -- Dismissed link suggestions (persisted per note, per kind/target)
        CREATE TABLE IF NOT EXISTS denied_links (
            note_path TEXT NOT NULL,
            kind TEXT NOT NULL,
            target TEXT NOT NULL,
            matched_text TEXT,
            PRIMARY KEY (note_path, kind, target, matched_text)
        );

        -- Semantic embeddings for the local vector search engine
        CREATE TABLE IF NOT EXISTS embeddings (
            note_id TEXT PRIMARY KEY,
            vector BLOB NOT NULL,
            updated_at INTEGER,
            FOREIGN KEY(note_id) REFERENCES notes(id) ON DELETE CASCADE
        );

        -- Block-level embeddings (paragraph/section chunks) for precise,
        -- specific-part semantic suggestions
        CREATE TABLE IF NOT EXISTS block_embeddings (
            note_id TEXT NOT NULL,
            block_id TEXT NOT NULL,
            text TEXT NOT NULL,
            vector BLOB NOT NULL,
            updated_at INTEGER,
            PRIMARY KEY (note_id, block_id),
            FOREIGN KEY(note_id) REFERENCES notes(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_block_embeddings_note ON block_embeddings(note_id);

        -- @keyword topic tags: any mention of an @tag in a note groups it
        -- into that topic. Synced on every save/rename via `sync_note_tags`.
        CREATE TABLE IF NOT EXISTS tags (
            note_id TEXT NOT NULL,
            tag_name TEXT NOT NULL,
            PRIMARY KEY (note_id, tag_name),
            FOREIGN KEY(note_id) REFERENCES notes(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_tags_name ON tags(tag_name);

        -- Version history base and deltas for version control
        CREATE TABLE IF NOT EXISTS note_history_base (
            note_path TEXT PRIMARY KEY,
            original_content TEXT NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );

        CREATE TABLE IF NOT EXISTS note_history_deltas (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            note_path TEXT NOT NULL,
            delta_patch TEXT NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (note_path) REFERENCES note_history_base(note_path) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_note_history_deltas_path ON note_history_deltas(note_path);
        CREATE INDEX IF NOT EXISTS idx_note_history_deltas_path_id ON note_history_deltas(note_path, id ASC);

        -- Unified chat library: Co-Pilot conversations persist here directly;
        -- Notebook conversations live in the backend (SurrealDB + LangGraph)
        -- and are surfaced here as linked entries (origin='notebook') so both
        -- surfaces share one history list. Vault-scoped like everything else.
        CREATE TABLE IF NOT EXISTS chat_sessions (
            id TEXT PRIMARY KEY,
            vault_id TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT 'Conversation',
            origin TEXT NOT NULL DEFAULT 'copilot',
            notebook_session_id TEXT,
            notebook_id TEXT,
            source_id TEXT,
            model TEXT,
            created_at INTEGER NOT NULL DEFAULT (unixepoch()),
            updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
            message_count INTEGER NOT NULL DEFAULT 0,
            FOREIGN KEY(vault_id) REFERENCES knowledge_vaults(id) ON DELETE CASCADE,
            UNIQUE(vault_id, notebook_session_id)
        );
        CREATE INDEX IF NOT EXISTS idx_chat_sessions_vault ON chat_sessions(vault_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_chat_sessions_origin ON chat_sessions(vault_id, origin);

        CREATE TABLE IF NOT EXISTS chat_messages (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL DEFAULT '',
            metadata TEXT,
            created_at INTEGER NOT NULL DEFAULT (unixepoch()),
            FOREIGN KEY(session_id) REFERENCES chat_sessions(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_chat_messages_session ON chat_messages(session_id, created_at ASC);
        "#,
    )
    .map_err(format_ddl_error)?;
    // Additive columns for databases created before scale upgrades.
    ensure_column(conn, "notes", "mtime_ns", "INTEGER")?;
    ensure_column(conn, "notes", "size_bytes", "INTEGER")?;
    ensure_column(conn, "notes", "parent_rel", "TEXT NOT NULL DEFAULT ''")?;
    ensure_notes_parent_rel_schema(conn)?;
    if notes_existed && !notes_had_parent_rel {
        backfill_upgraded_notes_parent_rel(conn)?;
    }
    ensure_notes_indexes(conn)?;
    // links/tags are created above, so deferred indexes can run only after them.
    crate::knowledge::schema::create_deferred_indexes_if_small(conn)?;
    Ok(())
}

/// Populates `notes.parent_rel`, `knowledge_notes.parent_rel`, and
/// `vault_folders` counts when upgrading an existing database whose `notes`
/// table predated the `parent_rel` column.
fn backfill_upgraded_notes_parent_rel(conn: &Connection) -> Result<(), String> {
    use crate::vault_tree::{
        folder_name_of, note_parent_rel, parent_rel_of, prefix_upper_bound, vault_path_prefix,
        vault_root_key,
    };
    const BATCH_SIZE: usize = 2_000;

    let has_knowledge_vaults: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_vaults')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !has_knowledge_vaults {
        return Ok(());
    }

    let has_knowledge_notes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_notes')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?
        && column_shape(conn, "knowledge_notes", "parent_rel")?.is_some();

    let vaults: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, root FROM knowledge_vaults")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };

    for (vault_id, root_str) in vaults {
        let root_key = vault_root_key(Path::new(&root_str));
        let prefix = vault_path_prefix(&root_key);
        let upper = prefix_upper_bound(&prefix);

        let mut folder_note_counts: HashMap<String, i64> = HashMap::new();
        let mut all_folders: HashSet<String> = HashSet::new();
        let mut after: Option<String> = None;

        loop {
            let ids: Vec<String> = match after.as_deref() {
                None => {
                    let mut stmt = conn
                        .prepare_cached(
                            "SELECT id FROM notes WHERE id >= ?1 AND id < ?2 ORDER BY id LIMIT ?3",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(params![prefix, upper, BATCH_SIZE as i64], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?
                }
                Some(cursor) => {
                    let mut stmt = conn
                        .prepare_cached(
                            "SELECT id FROM notes WHERE id > ?1 AND id < ?2 ORDER BY id LIMIT ?3",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(params![cursor, upper, BATCH_SIZE as i64], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?
                }
            };
            if ids.is_empty() {
                break;
            }
            after = ids.last().cloned();

            let updates: Vec<(String, String)> = ids
                .into_iter()
                .map(|id| {
                    let parent_rel = note_parent_rel(Path::new(&root_key), &id);
                    if !parent_rel.is_empty() {
                        *folder_note_counts.entry(parent_rel.clone()).or_insert(0) += 1;
                        let mut current = parent_rel.clone();
                        while !current.is_empty() {
                            if !all_folders.insert(current.clone()) {
                                break;
                            }
                            current = parent_rel_of(&current);
                        }
                    }
                    (id, parent_rel)
                })
                .collect();

            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            {
                let mut update_note = tx
                    .prepare_cached("UPDATE notes SET parent_rel = ?1 WHERE id = ?2")
                    .map_err(|e| e.to_string())?;
                let mut update_knowledge = if has_knowledge_notes {
                    Some(
                        tx.prepare_cached(
                            "UPDATE knowledge_notes SET parent_rel = ?1 WHERE vault_id = ?2 AND path = ?3",
                        )
                        .map_err(|e| e.to_string())?,
                    )
                } else {
                    None
                };
                for (id, parent_rel) in &updates {
                    update_note
                        .execute(params![parent_rel, id])
                        .map_err(|e| e.to_string())?;
                    if let Some(stmt) = update_knowledge.as_mut() {
                        stmt.execute(params![parent_rel, vault_id, id])
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        let mut sorted_folders: Vec<String> = all_folders.into_iter().collect();
        sorted_folders.sort();
        let mut direct_folder_counts: HashMap<String, i64> = HashMap::new();
        for rel in &sorted_folders {
            let parent = parent_rel_of(rel);
            if !parent.is_empty() {
                *direct_folder_counts.entry(parent).or_insert(0) += 1;
            }
        }

        for chunk in sorted_folders.chunks(BATCH_SIZE) {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            {
                let mut upsert = tx
                    .prepare_cached(
                        "INSERT INTO vault_folders(vault_root, rel_path, parent_rel, name, direct_folder_count, direct_note_count)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(vault_root, rel_path) DO UPDATE SET
                             parent_rel = excluded.parent_rel,
                             name = excluded.name,
                             direct_folder_count = excluded.direct_folder_count,
                             direct_note_count = excluded.direct_note_count",
                    )
                    .map_err(|e| e.to_string())?;
                for rel in chunk {
                    let parent = parent_rel_of(rel);
                    let name = folder_name_of(rel);
                    let folder_count = direct_folder_counts.get(rel).copied().unwrap_or(0);
                    let note_count = folder_note_counts.get(rel).copied().unwrap_or(0);
                    upsert
                        .execute(params![
                            root_key,
                            rel,
                            parent,
                            name,
                            folder_count,
                            note_count
                        ])
                        .map_err(|e| e.to_string())?;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
    }

    Ok(())
}

/// Adds `column` to `table` when an older schema predates it.
fn ensure_column(conn: &Connection, table: &str, column: &str, definition: &str) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            params![table, column],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Returns `(notnull, default_value)` for a table column.
fn column_shape(
    conn: &Connection,
    table: &str,
    column: &str,
) -> Result<Option<(bool, Option<String>)>, String> {
    conn.query_row(
        "SELECT \"notnull\", dflt_value FROM pragma_table_info(?1) WHERE name=?2",
        params![table, column],
        |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, Option<String>>(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// Ensures `notes.parent_rel` is `TEXT NOT NULL DEFAULT ''` and has no legacy
/// NULL values. Older databases created with a nullable column are rebuilt
/// once (copying `COALESCE(parent_rel, '')`) so downstream queries can compare
/// `parent_rel = ?` directly against the B-tree index.
fn ensure_notes_parent_rel_schema(conn: &Connection) -> Result<(), String> {
    let shape = column_shape(conn, "notes", "parent_rel")?;
    let needs_rebuild = match shape {
        None => return Ok(()),
        Some((not_null, default)) => {
            !not_null || default.as_deref().map(str::trim) != Some("''")
        }
    };
    if needs_rebuild {
        conn.execute_batch("PRAGMA foreign_keys=OFF;")
            .map_err(|e| e.to_string())?;
        let rebuild = (|| -> Result<(), String> {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute_batch(
                r#"
                DROP TABLE IF EXISTS notes__schema_new;
                CREATE TABLE notes__schema_new (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    path TEXT NOT NULL,
                    updated_at INTEGER,
                    mtime_ns INTEGER,
                    size_bytes INTEGER,
                    parent_rel TEXT NOT NULL DEFAULT ''
                );
                INSERT INTO notes__schema_new (id, title, path, updated_at, mtime_ns, size_bytes, parent_rel)
                    SELECT id, title, path, updated_at, mtime_ns, size_bytes, COALESCE(parent_rel, '')
                    FROM notes;
                DROP TABLE notes;
                ALTER TABLE notes__schema_new RENAME TO notes;
                CREATE INDEX IF NOT EXISTS idx_notes_parent_rel
                    ON notes(parent_rel, title COLLATE NOCASE, id);
                CREATE INDEX IF NOT EXISTS idx_notes_title_nocase ON notes(title COLLATE NOCASE);
                CREATE INDEX IF NOT EXISTS idx_notes_id_nocase ON notes(id COLLATE NOCASE);
                "#,
            )
            .map_err(format_ddl_error)?;
            tx.commit().map_err(|e| e.to_string())
        })();
        let _ = conn.execute_batch("PRAGMA foreign_keys=ON;");
        rebuild?;
    }
    // Normalize any legacy NULLs once. The schema_meta stamp keeps startup
    // O(1) instead of scanning a million-row table on every open.
    let done: Option<String> = conn
        .query_row(
            "SELECT value FROM schema_meta WHERE key='notes_parent_rel_normalized_v1'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if done.is_none() {
        conn.execute(
            "UPDATE notes SET parent_rel = '' WHERE parent_rel IS NULL",
            [],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta(key, value) VALUES ('notes_parent_rel_normalized_v1', '1')",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Ensures a named index exists with a required definition fragment. Older
/// definitions lacking required columns are dropped and recreated so SQLite
/// can pick the intended B-tree seek.
fn ensure_index_definition(
    conn: &Connection,
    name: &str,
    desired_sql: &str,
    required_fragment: &str,
) -> Result<(), String> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name=?1",
            params![name],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let needs_create = match existing {
        None => true,
        Some(sql) => {
            let compact: String = sql
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("");
            !compact.contains(required_fragment)
        }
    };
    if needs_create {
        conn.execute(&format!("DROP INDEX IF EXISTS {name}"), [])
            .map_err(|e| e.to_string())?;
        conn.execute(desired_sql, [])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn ensure_notes_indexes(conn: &Connection) -> Result<(), String> {
    ensure_index_definition(
        conn,
        "idx_notes_parent_rel",
        "CREATE INDEX idx_notes_parent_rel ON notes(parent_rel, title COLLATE NOCASE, id)",
        ",id)",
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_notes_title_nocase ON notes(title COLLATE NOCASE)",
        [],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_notes_id_nocase ON notes(id COLLATE NOCASE)",
        [],
    )
    .map_err(|e| e.to_string())?;
    let has_knowledge_notes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_notes')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if has_knowledge_notes {
        ensure_index_definition(
            conn,
            "idx_knowledge_notes_path_nocase",
            "CREATE INDEX idx_knowledge_notes_path_nocase ON knowledge_notes(vault_id, deleted, path COLLATE NOCASE)",
            "(vault_id,deleted,pathcollatenocase)",
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_title_nocase
             ON knowledge_notes(vault_id, deleted, title COLLATE NOCASE)",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Normalizes a topic tag: trims whitespace and strips any leading `@`/`#`.
/// Returns `None` for an empty tag.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let mut value = raw.trim();
    loop {
        let next = value.trim_start_matches(['@', '#']).trim();
        if next == value {
            break;
        }
        value = next;
    }
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Case-insensitive grouping key for a tag.
pub fn tag_key(raw: &str) -> Option<String> {
    normalize_tag(raw).map(|value| value.to_lowercase())
}

fn inline_tag_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"@([A-Za-z][\w-]*)").expect("valid inline tag regex"))
}

fn mask_range(mask: &mut [bool], start: usize, end: usize) {
    let start = start.min(mask.len());
    let end = end.min(mask.len());
    if start < end {
        mask[start..end].fill(true);
    }
}

fn mask_regex_matches(regex: &regex::Regex, content: &str, mask: &mut [bool]) {
    for matched in regex.find_iter(content) {
        mask_range(mask, matched.start(), matched.end());
    }
}

fn mask_markdown_link_targets(content: &str, mask: &mut [bool]) {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"(\[[^\]\n]*\])\([^)\n]*\)").expect("valid markdown link regex")
    });
    for cap in re.captures_iter(content) {
        if let (Some(label), Some(whole)) = (cap.get(1), cap.get(0)) {
            // Keep the visible label; blank only `(destination)`.
            mask_range(mask, label.end(), whole.end());
        }
    }
}

fn mask_fenced_code_blocks(content: &str, mask: &mut [bool]) {
    let mut fence: Option<(u8, usize)> = None;
    let mut offset = 0usize;
    for segment in content.split_inclusive('\n') {
        let start = offset;
        offset += segment.len();
        let line = segment.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start_matches(' ');
        let code_line = line.len() - trimmed.len() <= 3;
        if let Some((marker, len)) = fence {
            mask_range(mask, start, offset);
            if code_line {
                let run = trimmed.bytes().take_while(|&b| b == marker).count();
                if run >= len && trimmed[run..].trim_matches([' ', '\t']).is_empty() {
                    fence = None;
                }
            }
            continue;
        }
        if !code_line {
            continue;
        }
        let bytes = trimmed.as_bytes();
        if let Some(&first) = bytes.first() {
            if first == b'`' || first == b'~' {
                let run = bytes.iter().take_while(|&&b| b == first).count();
                if run >= 3 {
                    fence = Some((first, run));
                    mask_range(mask, start, offset);
                }
            }
        }
    }
}

fn mask_inline_code_spans(content: &str, mask: &mut [bool]) {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'`' && !mask[i] {
            let mut run = 1usize;
            while i + run < len && bytes[i + run] == b'`' {
                run += 1;
            }
            let mut j = i + run;
            let mut close: Option<usize> = None;
            while j < len {
                if bytes[j] == b'`' && !mask[j] {
                    let mut close_run = 1usize;
                    while j + close_run < len && bytes[j + close_run] == b'`' {
                        close_run += 1;
                    }
                    if close_run == run {
                        close = Some(j + close_run);
                        break;
                    }
                    j += close_run;
                } else {
                    j += 1;
                }
            }
            if let Some(end) = close {
                mask_range(mask, i, end);
                i = end;
                continue;
            }
            i += run;
            continue;
        }
        i += 1;
    }
}

/// Blanks non-prose regions before inline `@tag` scanning while preserving
/// character/line boundaries: frontmatter, fenced/inline code, HTML
/// script/style blocks, Markdown link/image destinations, autolinks, bare
/// URLs, and quoted `@`-prefixed JSON/JS string tokens.
fn strip_non_tag_regions(content: &str) -> String {
    let mut mask = vec![false; content.len()];
    if let Some(end) = frontmatter_end_bytes(content) {
        mask_range(&mut mask, 0, end);
    }
    mask_fenced_code_blocks(content, &mut mask);
    mask_inline_code_spans(content, &mut mask);
    static SCRIPT_STYLE_RE: OnceLock<regex::Regex> = OnceLock::new();
    let script_style = SCRIPT_STYLE_RE.get_or_init(|| {
        regex::Regex::new(r"(?is)<script\b[^>]*>.*?</script\s*>|<style\b[^>]*>.*?</style\s*>")
            .expect("valid script/style regex")
    });
    mask_regex_matches(script_style, content, &mut mask);
    mask_markdown_link_targets(content, &mut mask);
    static AUTOLINK_RE: OnceLock<regex::Regex> = OnceLock::new();
    let autolink = AUTOLINK_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)<(?:https?://|mailto:)[^>\s]+>").expect("valid autolink regex")
    });
    mask_regex_matches(autolink, content, &mut mask);
    static BARE_URL_RE: OnceLock<regex::Regex> = OnceLock::new();
    let bare_url = BARE_URL_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:https?://|www\.)\S+").expect("valid bare URL regex")
    });
    mask_regex_matches(bare_url, content, &mut mask);
    static QUOTED_AT_RE: OnceLock<regex::Regex> = OnceLock::new();
    let quoted_at = QUOTED_AT_RE.get_or_init(|| {
        regex::Regex::new(r#""@[^"\n]*"|'@[^'\n]*'"#).expect("valid quoted at-token regex")
    });
    mask_regex_matches(quoted_at, content, &mut mask);
    let bytes = content.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    for (index, &byte) in bytes.iter().enumerate() {
        if mask[index] && byte != b'\n' && byte != b'\r' {
            out.push(b' ');
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).expect("masked content preserves UTF-8 boundaries")
}

fn is_inline_tag_boundary(text: &str, at: usize) -> bool {
    let mut before = text[..at].chars().rev();
    match before.next() {
        None => true,
        Some(' ' | '\t' | '\n' | '\r') => true,
        Some('(' | '[') => before.next().map_or(true, |prev| prev != ']'),
        _ => false,
    }
}

/// CSS/JS/JSDoc at-keywords that are never user topic tags when they appear as
/// inline `@keyword` body text. YAML frontmatter `tags:` still honors them.
fn is_reserved_inline_at_keyword(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "media"
            | "keyframes"
            | "import"
            | "charset"
            | "supports"
            | "layer"
            | "page"
            | "property"
            | "font-face"
            | "namespace"
            | "starting-style"
            | "container"
            | "scope"
            | "tailwind"
            | "apply"
            | "custom-variant"
            | "plugin"
            | "source"
            | "theme"
            | "utility"
            | "variant"
            | "param"
            | "returns"
            | "return"
            | "throws"
            | "deprecated"
            | "override"
            | "see"
            | "example"
            | "type"
            | "typedef"
            | "template"
            | "context"
            | "id"
            | "graph"
    )
}

/// Replaces the topic-tag rows for `note_id` from its content. Tags come from
/// both YAML frontmatter `tags:` and inline `@topic` mentions. Every tag is
/// trimmed, leading `@`/`#` stripped, and deduplicated case-insensitively
/// (first spelling wins as the canonical casing). Called on every save/rename
/// so groups stay live.
///
/// Inline boundary rule: `@` must start the text, follow whitespace, or follow
/// `(`/`[` (when that delimiter is not itself preceded by `]`). URLs, emails,
/// slash-prefixed handles, punctuation-glued tokens, and quoted/code/HTML
/// content are never treated as tags. Reserved CSS/JS/JSDoc at-keywords are
/// filtered out.
pub fn sync_note_tags(conn: &Connection, note_id: &str, content: &str) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    sync_note_tags_in_tx(&tx, note_id, content)?;
    tx.commit().map_err(|e| e.to_string())
}

/// The topic tags of a note with this content, in the order they are stored.
pub(crate) fn note_tags(content: &str) -> Vec<String> {
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut ordered: Vec<String> = Vec::new();
    let mut add = |raw: &str| {
        if let Some(clean) = normalize_tag(raw) {
            let key = clean.to_lowercase();
            if !seen.contains_key(&key) {
                seen.insert(key, clean.clone());
                ordered.push(clean);
            }
        }
    };

    let mut yaml_tags = crate::note_properties::list(content, "tags");
    if yaml_tags.is_empty() {
        yaml_tags = raw_frontmatter_tags(content);
    }
    for tag in yaml_tags {
        add(&tag);
    }
    let sanitized = strip_non_tag_regions(content);
    let re = inline_tag_regex();
    for cap in re.captures_iter(&sanitized) {
        let m = cap.get(0).expect("whole match");
        if !is_inline_tag_boundary(&sanitized, m.start()) {
            continue;
        }
        if let Some(tag) = cap.get(1) {
            if is_reserved_inline_at_keyword(tag.as_str()) {
                continue;
            }
            add(tag.as_str());
        }
    }
    ordered
}

/// Whether the stored tag rows of `note_id` are exactly `tags`.
pub(crate) fn stored_tags_match(
    conn: &Connection,
    note_id: &str,
    tags: &[String],
) -> Result<bool, String> {
    let existing: std::collections::HashSet<String> = {
        let mut stmt = conn
            .prepare_cached("SELECT tag_name FROM tags WHERE note_id = ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![note_id], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    Ok(existing.len() == tags.len() && tags.iter().all(|tag| existing.contains(tag)))
}

/// `sync_note_tags` inside the caller's write transaction.
pub(crate) fn sync_note_tags_in_tx(
    conn: &Connection,
    note_id: &str,
    content: &str,
) -> Result<(), String> {
    let tx = conn;
    let ordered = note_tags(content);
    let unchanged = stored_tags_match(tx, note_id, &ordered)?;
    if !unchanged {
        crate::topics::mark(tx, note_id);
        tx.prepare_cached("DELETE FROM tags WHERE note_id = ?1")
            .map_err(|e| e.to_string())?
            .execute(params![note_id])
            .map_err(|e| e.to_string())?;
        if !ordered.is_empty() {
            let mut insert = tx
                .prepare_cached("INSERT OR IGNORE INTO tags (note_id, tag_name) VALUES (?1, ?2)")
                .map_err(|e| e.to_string())?;
            for tag in ordered {
                insert
                    .execute(params![note_id, tag])
                    .map_err(|e| e.to_string())?;
            }
        }
        bump_tag_generation(tx)?;
    }
    crate::knowledge::refresh_meta_fts(&tx, note_id)?;
    Ok(())
}

/// All topic groups: `(tag_name, [(note_id, title)])`, grouped
/// case-insensitively so `@Physics` and `tags: [physics]` collapse into one
/// topic. Sorted by tag then title, ready for the Topics tab.
pub fn get_topic_groups(conn: &Connection) -> Result<Vec<(String, Vec<(String, String)>)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT t.tag_name, t.note_id, n.title
             FROM tags t JOIN notes n ON n.id = t.note_id
             ORDER BY lower(trim(ltrim(t.tag_name,'@# '))), n.title COLLATE NOCASE, t.note_id",
        )
        .map_err(|e| e.to_string())?;

    struct Group {
        key: String,
        display: String,
        notes: Vec<(String, String)>,
        seen_notes: HashSet<String>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let raw_tag: String = row.get(0).map_err(|e| e.to_string())?;
        let note_id: String = row.get(1).map_err(|e| e.to_string())?;
        let title: String = row.get(2).map_err(|e| e.to_string())?;
        let display = normalize_tag(&raw_tag).unwrap_or_else(|| raw_tag.clone());
        let key = display.to_lowercase();
        match groups.last_mut() {
            Some(group) if group.key == key => {
                if group.seen_notes.insert(note_id.clone()) {
                    group.notes.push((note_id, title));
                }
            }
            _ => {
                let mut seen_notes = HashSet::new();
                seen_notes.insert(note_id.clone());
                groups.push(Group {
                    key,
                    display,
                    notes: vec![(note_id, title)],
                    seen_notes,
                });
            }
        }
    }
    Ok(groups
        .into_iter()
        .map(|group| (group.display, group.notes))
        .collect())
}

/// Returns all (id, title) and (note_id, alias) pairs for the NoteLinker.
///
/// Note: tuples are ordered as (id, text) so they can be passed directly to
/// `NoteLinker::new()`, which expects the note id as the first element.
pub fn get_vault_dictionary(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    let mut dictionary = Vec::new();

    {
        let mut stmt = conn
            .prepare("SELECT id, title FROM notes WHERE title IS NOT NULL AND title != ''")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let title: String = row.get(1)?;
                Ok((id, title))
            })
            .map_err(|e| e.to_string())?;
        for item in rows {
            dictionary.push(item.map_err(|e| e.to_string())?);
        }
    }

    {
        let mut stmt = conn
            .prepare("SELECT note_id, alias FROM aliases WHERE alias IS NOT NULL AND alias != ''")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let note_id: String = row.get(0)?;
                let alias: String = row.get(1)?;
                Ok((note_id, alias))
            })
            .map_err(|e| e.to_string())?;
        for item in rows {
            dictionary.push(item.map_err(|e| e.to_string())?);
        }
    }

    Ok(dictionary)
}

/// Inserts or updates a note and its aliases in a single transaction.
pub fn upsert_note(
    conn: &Connection,
    id: &str,
    title: &str,
    path: &str,
    aliases: &[String],
) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    upsert_note_in_tx(&tx, id, title, path, aliases)?;
    tx.commit().map_err(|e| e.to_string())
}

/// `upsert_note` inside the caller's write transaction.
pub(crate) fn upsert_note_in_tx(
    conn: &Connection,
    id: &str,
    title: &str,
    path: &str,
    aliases: &[String],
) -> Result<(), String> {
    upsert_note_with_stat_in_tx(conn, id, title, path, aliases, None, None, None)
}

/// Inserts or updates a note together with filesystem stat/tree metadata.
/// `None` stat fields keep the previously stored value on conflict.
pub fn upsert_note_with_stat(
    conn: &Connection,
    id: &str,
    title: &str,
    path: &str,
    aliases: &[String],
    mtime_ns: Option<i64>,
    size_bytes: Option<i64>,
    parent_rel: Option<&str>,
) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    upsert_note_with_stat_in_tx(
        &tx, id, title, path, aliases, mtime_ns, size_bytes, parent_rel,
    )?;
    tx.commit().map_err(|e| e.to_string())
}

/// `upsert_note_with_stat` inside the caller's write transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_note_with_stat_in_tx(
    conn: &Connection,
    id: &str,
    title: &str,
    path: &str,
    aliases: &[String],
    mtime_ns: Option<i64>,
    size_bytes: Option<i64>,
    parent_rel: Option<&str>,
) -> Result<(), String> {
    let tx = conn;
    let known_title: Option<String> = tx
        .prepare_cached("SELECT title FROM notes WHERE id=?1")
        .map_err(|e| e.to_string())?
        .query_row([id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if known_title.as_deref() != Some(title) {
        bump_tag_generation(tx)?;
        crate::topics::mark(tx, id);
    }
    tx.prepare_cached(
        "INSERT INTO notes (id, title, path, updated_at, mtime_ns, size_bytes, parent_rel)
         VALUES (?1, ?2, ?3, strftime('%s','now'), ?4, ?5, COALESCE(?6, ''))
         ON CONFLICT(id) DO UPDATE SET
            title = excluded.title,
            path = excluded.path,
            updated_at = excluded.updated_at,
            mtime_ns = COALESCE(excluded.mtime_ns, notes.mtime_ns),
            size_bytes = COALESCE(excluded.size_bytes, notes.size_bytes),
            parent_rel = CASE WHEN ?6 IS NULL THEN notes.parent_rel ELSE excluded.parent_rel END",
    )
    .map_err(|e| e.to_string())?
    .execute(params![id, title, path, mtime_ns, size_bytes, parent_rel])
    .map_err(|e| e.to_string())?;

    replace_aliases_in_tx(tx, id, aliases)?;

    crate::knowledge::refresh_meta_fts(&tx, path)?;
    note_graph_changed();
    Ok(())
}

/// Stores filesystem stat + parent folder metadata on the knowledge note row.
pub(crate) fn set_knowledge_note_stat_in_tx(
    conn: &Connection,
    vault_id: &str,
    path: &str,
    mtime_ns: Option<i64>,
    size_bytes: Option<i64>,
    parent_rel: Option<&str>,
) -> Result<(), String> {
    conn.prepare_cached(
        "UPDATE knowledge_notes SET
            mtime_ns=COALESCE(?3, mtime_ns),
            size_bytes=COALESCE(?4, size_bytes),
            parent_rel=COALESCE(?5, parent_rel)
         WHERE vault_id=?1 AND path=?2 AND deleted=0",
    )
    .map_err(|e| e.to_string())?
    .execute(params![vault_id, path, mtime_ns, size_bytes, parent_rel])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Re-points every path-keyed row whose id/path starts with `old_prefix` to
/// `new_prefix` (used when a folder is renamed on disk). Runs inside a
/// transaction with FK enforcement off, mirroring the single-file rename in
/// the watcher: notes, aliases, backlinks, applied links, embeddings, block
/// embeddings, tags, denied links and version history all follow the move so
/// semantic/block suggestions and history survive a folder rename.
fn repoint_paths_sql(table: &str, col: &str) -> String {
    format!(
        "UPDATE {table} SET {col} = ?2 || substr({col}, length(?1)+1) \
         WHERE {col} >= ?1 AND {col} < ?3"
    )
}

pub fn rename_folder_paths(
    conn: &Connection,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    rename_folder_paths_in_tx(&tx, old_prefix, new_prefix)?;
    tx.commit().map_err(|e| e.to_string())?;
    note_graph_changed();
    Ok(())
}

/// `rename_folder_paths` inside the caller's write transaction.
pub(crate) fn rename_folder_paths_in_tx(
    tx: &Connection,
    old_prefix: &str,
    new_prefix: &str,
) -> Result<(), String> {
    // Match the spelling used by every other writer. Appending the native
    // separator (not a hardcoded `/`) keeps Windows paths in `C:\...` form and
    // prevents prefix updates from missing mixed-separator rows.
    let old_prefix = format!(
        "{}{}",
        crate::path_util::path_id(Path::new(old_prefix)),
        if old_prefix.starts_with('/') {
            '/'
        } else {
            std::path::MAIN_SEPARATOR
        }
    );
    let new_prefix = format!(
        "{}{}",
        crate::path_util::path_id(Path::new(new_prefix)),
        if new_prefix.starts_with('/') {
            '/'
        } else {
            std::path::MAIN_SEPARATOR
        }
    );
    let old_upper = crate::vault_tree::prefix_upper_bound(&old_prefix);
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")
        .map_err(|e| e.to_string())?;

    // Record moves in bounded pages instead of loading every moved path.
    let mut cursor = String::new();
    loop {
        let paths: Vec<String> = {
            let mut stmt = tx
                .prepare_cached(RENAME_PAGE_SQL)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![&old_prefix, &old_upper, &cursor], |r| r.get(0))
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
        for path in &paths {
            crate::knowledge::record_path_change(tx, path, "note_moved")?;
        }
        if page_len < 1000 {
            break;
        }
    }
    tx.prepare_cached("UPDATE knowledge_notes SET revision=revision+1,updated_at=unixepoch() WHERE path >= ?1 AND path < ?2")
        .map_err(|e| e.to_string())?
        .execute(params![&old_prefix, &old_upper])
        .map_err(|e| e.to_string())?;

    // Range seeks instead of substr() scans: `_`/`%` in folder names are plain
    // characters here, and the exclusive upper bound keeps siblings such as
    // `Area 2`/`Area2` out of `Area`'s range.
    let re_point = |tx: &Connection, table: &str, col: &str| -> Result<(), String> {
        let sql = repoint_paths_sql(table, col);
        tx.prepare_cached(&sql)
            .map_err(|e| e.to_string())?
            .execute(params![&old_prefix, &new_prefix, &old_upper])
            .map_err(|e| e.to_string())?;
        Ok(())
    };
    re_point(tx, "knowledge_notes", "path")?;
    re_point(tx, "knowledge_embedding_provenance", "path")?;
    re_point(tx, "notes", "id")?;
    re_point(tx, "notes", "path")?;
    re_point(tx, "aliases", "note_id")?;
    re_point(tx, "backlinks", "source_path")?;
    re_point(tx, "backlinks", "target_path")?;
    // `links.source` is a path; `links.target` is a raw title (only re-point
    // it when it happens to carry a path, mirroring the watcher's rename).
    re_point(tx, "links", "source")?;
    re_point(tx, "links", "target")?;
    re_point(tx, "resolved_graph_edges", "source")?;
    re_point(tx, "resolved_graph_edges", "target")?;
    re_point(tx, "embeddings", "note_id")?;
    re_point(tx, "block_embeddings", "note_id")?;
    re_point(tx, "block_vectors_i8", "note_id")?;
    re_point(tx, "tags", "note_id")?;
    re_point(tx, "denied_links", "note_path")?;
    re_point(tx, "note_history_base", "note_path")?;
    re_point(tx, "note_history_deltas", "note_path")?;
    // After the rows have moved: the old paths by what was counted, the new by
    // their tags.
    crate::topics::mark_range(tx, &old_prefix, &old_upper);
    crate::topics::mark_range(tx, &new_prefix, &crate::vault_tree::prefix_upper_bound(&new_prefix));
    if let Some(vault_id) = vault_id_for_path(tx, &old_prefix) {
        tx.prepare_cached(
            "UPDATE graph_node_degree SET note_id = ?2 || substr(note_id, length(?1)+1)
             WHERE vault_id = ?4 AND note_id >= ?1 AND note_id < ?3",
        )
        .map_err(|e| e.to_string())?
        .execute(params![&old_prefix, &new_prefix, &old_upper, &vault_id])
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn vault_id_for_path(conn: &Connection, path: &str) -> Option<String> {
    let mut stmt = conn
        .prepare_cached("SELECT id,root FROM knowledge_vaults")
        .ok()?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok()?;
    let mut best: Option<(usize, String)> = None;
    for row in rows.flatten() {
        let prefix = crate::vault_tree::vault_path_prefix(&row.1);
        if path.starts_with(&prefix)
            && best
                .as_ref()
                .map_or(true, |(length, _)| prefix.len() > *length)
        {
            best = Some((prefix.len(), row.0));
        }
    }
    best.map(|(_, id)| id)
}

/// Removes every index entry whose path no longer exists on disk.
///
/// `index_vault` upserts only the files it finds, so without this purge a
/// deleted note would leave "ghost" rows behind (the app-side `delete_file`
/// masks its own remove event, so the watcher's `handle_remove` never runs
/// for it). Ghosts would then surface in the graph, the backlink panel and
/// the mention dictionary. Embeddings/block embeddings are cleaned up by
/// their `ON DELETE CASCADE` when the `notes` row goes.
pub fn purge_stale_notes(conn: &Connection, existing: &HashSet<String>) -> Result<(), String> {
    const BATCH: usize = 500;
    let mut removed_any = false;

    // Legacy `notes` rows.
    let mut cursor = String::new();
    loop {
        let ids: Vec<String> = {
            let mut stmt = conn
                .prepare_cached("SELECT id FROM notes WHERE id > ?1 ORDER BY id LIMIT ?2")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![&cursor, BATCH as i64], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        if let Some(last) = ids.last() {
            cursor = last.clone();
        }
        let stale: Vec<String> = ids
            .into_iter()
            .filter(|id| !existing.contains(id))
            .collect();
        if !stale.is_empty() {
            let tx = begin_immediate(conn)?;
            let stale_json = serde_json::to_string(&stale).map_err(|e| e.to_string())?;
            crate::topics::mark_selected(&tx, "SELECT value FROM json_each(?1)", [&stale_json]);
            tx.prepare_cached("DELETE FROM notes WHERE id IN (SELECT value FROM json_each(?1))")
                .map_err(|e| e.to_string())?
                .execute([&stale_json])
                .map_err(|e| e.to_string())?;
            bump_tag_generation(&tx)?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        if page_len < BATCH {
            break;
        }
    }

    // Backlinks by source path then target path, keyset paginated.
    for column in ["source_path", "target_path"] {
        let mut cursor = String::new();
        loop {
            let paths: Vec<String> = {
                let mut stmt = conn
                    .prepare_cached(&format!(
                        "SELECT DISTINCT {column} FROM backlinks
                         WHERE {column} > ?1 ORDER BY {column} LIMIT ?2"
                    ))
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![&cursor, BATCH as i64], |r| r.get::<_, String>(0))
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
            let stale: Vec<String> = paths
                .into_iter()
                .filter(|path| !existing.contains(path))
                .collect();
            if !stale.is_empty() {
                let tx = begin_immediate(conn)?;
                let stale_json = serde_json::to_string(&stale).map_err(|e| e.to_string())?;
                tx.prepare_cached(
                    "DELETE FROM backlinks
                     WHERE source_path IN (SELECT value FROM json_each(?1))
                        OR target_path IN (SELECT value FROM json_each(?1))",
                )
                .map_err(|e| e.to_string())?
                .execute([&stale_json])
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            if page_len < BATCH {
                break;
            }
        }
    }

    {
        // `links.target` stores a raw title (not a path) — uncreated notes are
        // legitimately represented as non-existent nodes, so only purge edges
        // whose SOURCE note is gone.
        let mut cursor = String::new();
        loop {
            let sources: Vec<String> = {
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT DISTINCT source FROM links
                         WHERE source IS NOT NULL AND source > ?1 ORDER BY source LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![&cursor, BATCH as i64], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            };
            if sources.is_empty() {
                break;
            }
            let page_len = sources.len();
            if let Some(last) = sources.last() {
                cursor = last.clone();
            }
            let stale: Vec<String> = sources
                .into_iter()
                .filter(|source| !existing.contains(source))
                .collect();
            if !stale.is_empty() {
                let tx = begin_immediate(conn)?;
                let stale_json = serde_json::to_string(&stale).map_err(|e| e.to_string())?;
                tx.prepare_cached("DELETE FROM links WHERE source IN (SELECT value FROM json_each(?1))")
                    .map_err(|e| e.to_string())?
                    .execute([&stale_json])
                    .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            if page_len < BATCH {
                break;
            }
        }
    }

    {
        let mut cursor = String::new();
        loop {
            let note_paths: Vec<String> = {
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT DISTINCT note_path FROM denied_links
                         WHERE note_path > ?1 ORDER BY note_path LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![&cursor, BATCH as i64], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            };
            if note_paths.is_empty() {
                break;
            }
            let page_len = note_paths.len();
            if let Some(last) = note_paths.last() {
                cursor = last.clone();
            }
            let stale: Vec<String> = note_paths
                .into_iter()
                .filter(|path| !existing.contains(path))
                .collect();
            if !stale.is_empty() {
                let tx = begin_immediate(conn)?;
                let stale_json = serde_json::to_string(&stale).map_err(|e| e.to_string())?;
                tx.prepare_cached(
                    "DELETE FROM denied_links WHERE note_path IN (SELECT value FROM json_each(?1))",
                )
                .map_err(|e| e.to_string())?
                .execute([&stale_json])
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            if page_len < BATCH {
                break;
            }
        }
    }

    // Orphan tag rows can survive legacy schemas or manual DB edits; prune any
    // tag whose note is no longer indexed in bounded batches.
    let mut batches = 0usize;
    while batches < 1000 {
        crate::topics::mark_selected(
            conn,
            "SELECT note_id FROM tags WHERE note_id NOT IN (SELECT id FROM notes) LIMIT 1000",
            [],
        );
        let removed = conn
            .execute(
                "DELETE FROM tags WHERE rowid IN (
                   SELECT rowid FROM tags
                   WHERE note_id NOT IN (SELECT id FROM notes)
                   LIMIT 1000
                 )",
                [],
            )
            .map_err(|e| e.to_string())?;
        if removed == 0 {
            break;
        }
        removed_any = true;
        batches += 1;
    }

    if removed_any {
        bump_tag_generation(conn)?;
    }
    note_graph_changed();
    Ok(())
}

/// Per-source/target backlink row cap and per-note total cap. A multi-MB note
/// can mention the same title hundreds of times; the LinkHub only surfaces a
/// handful of occurrences per target, so capping keeps the backlinks table (and
/// the inserts below) bounded instead of exploding with thousands of rows.
const MAX_BACKLINKS_PER_TARGET: usize = 5;
const MAX_BACKLINKS_PER_NOTE: usize = 500;

/// Byte offsets of every `\n` in `content` (used for O(log n) line lookups).
fn build_line_starts(content: &str) -> Vec<usize> {
    content
        .bytes()
        .enumerate()
        .filter(|&(_, b)| b == b'\n')
        .map(|(i, _)| i)
        .collect()
}

/// 1-based line number for a byte offset, via binary search over the newline
/// offsets. (The old `offset_to_line` rescanned the prefix per mention —
/// O(n) per mention, i.e. quadratic on multi-MB notes.)
fn line_number(line_starts: &[usize], offset: usize) -> i64 {
    let idx = line_starts.partition_point(|&p| p < offset);
    idx as i64 + 1
}

const NOTES_TITLE_SCOPE_SQL: &str =
    "SELECT id FROM notes WHERE title = ?1 COLLATE NOCASE AND id >= ?2 AND id < ?3";
const NOTES_ID_SCOPE_SQL: &str =
    "SELECT id FROM notes WHERE id = ?1 AND id >= ?2 AND id < ?3";
const NOTES_TITLE_LEGACY_SQL: &str = "SELECT id FROM notes WHERE title = ?1 COLLATE NOCASE";
const NOTES_ID_LEGACY_SQL: &str = "SELECT id FROM notes WHERE id = ?1";

/// Returns the `[prefix, upper_bound)` path range of the vault owning `path`.
/// Falls back to scanning the small `knowledge_vaults` table when the note is
/// not (yet) present in `knowledge_notes`.
fn vault_scope_for_path(conn: &Connection, path: &str) -> Option<(String, String)> {
    let root: Option<String> = conn
        .prepare_cached(
            "SELECT v.root FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id
             WHERE n.path=?1 LIMIT 1",
        )
        .ok()?
        .query_row([path], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    let root = match root {
        Some(root) => Some(root),
        None => {
            let roots: Vec<String> = conn
                .prepare_cached("SELECT root FROM knowledge_vaults")
                .ok()?
                .query_map([], |r| r.get::<_, String>(0))
                .ok()?
                .filter_map(Result::ok)
                .collect();
            roots
                .into_iter()
                .filter(|root| {
                    let prefix = crate::vault_tree::vault_path_prefix(root);
                    path.starts_with(&prefix)
                })
                .max_by_key(|root| root.len())
        }
    }?;
    let prefix = crate::vault_tree::vault_path_prefix(&root);
    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
    Some((prefix, upper))
}

fn resolve_backlink_targets(
    conn: &Connection,
    target: &str,
    scope: Option<&(String, String)>,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    match scope {
        Some((prefix, upper)) => {
            {
                let mut stmt = conn
                    .prepare_cached(NOTES_TITLE_SCOPE_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![target, prefix, upper], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let id = row.map_err(|e| e.to_string())?;
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                }
            }
            {
                let mut stmt = conn
                    .prepare_cached(NOTES_ID_SCOPE_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![target, prefix, upper], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let id = row.map_err(|e| e.to_string())?;
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                }
            }
        }
        None => {
            {
                let mut stmt = conn
                    .prepare_cached(NOTES_TITLE_LEGACY_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([target], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let id = row.map_err(|e| e.to_string())?;
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                }
            }
            {
                let mut stmt = conn
                    .prepare_cached(NOTES_ID_LEGACY_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([target], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let id = row.map_err(|e| e.to_string())?;
                    if seen.insert(id.clone()) {
                        out.push(id);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Clears old backlinks for `source_path` and inserts newly discovered matches
/// in a single atomic transaction. Self-links (source == target) are always
/// excluded. Each mention stores its source line range so backlinks support
/// block-level navigation.
pub fn update_backlinks(
    conn: &Connection,
    source_path: &str,
    mentions: &[LinkMention],
    content: &str,
) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    update_backlinks_in_tx(&tx, source_path, mentions, content)?;
    tx.commit().map_err(|e| e.to_string())
}

/// `update_backlinks` inside the caller's write transaction.
pub(crate) fn update_backlinks_in_tx(
    conn: &Connection,
    source_path: &str,
    mentions: &[LinkMention],
    content: &str,
) -> Result<(), String> {
    let tx = conn;
    tx.execute(
        "DELETE FROM backlinks WHERE source_path = ?1",
        params![source_path],
    )
    .map_err(|e| e.to_string())?;

    // Precompute newline offsets once; every mention then resolves its line via
    // binary search instead of rescaming the note prefix.
    let line_starts = build_line_starts(content);
    let scope = vault_scope_for_path(tx, source_path);
    let mut per_target: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut total = 0usize;
    // Targets already stored as mention backlinks. A note that is BOTH a
    // plain-text mention and a [[wikilink]] appears once — the mention row
    // wins, since it carries the matched text + line range.
    let mut inserted: std::collections::HashSet<String> = std::collections::HashSet::new();

    for mention in mentions {
        if mention.target_note_id == source_path {
            continue;
        }
        if let Some((prefix, _)) = scope.as_ref() {
            if !mention.target_note_id.starts_with(prefix.as_str()) {
                continue;
            }
        }
        if total >= MAX_BACKLINKS_PER_NOTE {
            break;
        }
        let count = per_target
            .entry(mention.target_note_id.clone())
            .or_insert(0);
        if *count >= MAX_BACKLINKS_PER_TARGET {
            continue;
        }
        *count += 1;
        total += 1;
        inserted.insert(mention.target_note_id.clone());
        let start_line = line_number(&line_starts, mention.start);
        let end_line = line_number(&line_starts, mention.end);
        tx.prepare_cached(
            "INSERT INTO backlinks (source_path, target_path, target_block_id, start_line, end_line, matched_text)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5)",
        )
        .map_err(|e| e.to_string())?
        .execute(params![
            source_path,
            mention.target_note_id,
            start_line,
            end_line,
            mention.matched_text,
        ])
        .map_err(|e| e.to_string())?;
    }

    // Applied [[wikilink]]s are backlinks too: the mention scanner skips
    // wikilink spans (they're already linked), so without this a note that
    // links to another via [[...]] would never appear under the target's
    // backlinks — the "Links to this note" case the UI already renders.
    // Target titles are resolved back to note ids (paths — id == path) via
    // the notes table; `matched_text` stays NULL for these rows.
    {
        for target in extract_applied_links(content) {
            if total >= MAX_BACKLINKS_PER_NOTE {
                break;
            }
            let ids = resolve_backlink_targets(tx, &target, scope.as_ref())?;
            for id in ids {
                if id == source_path || inserted.contains(&id) {
                    continue;
                }
                let count = per_target.entry(id.clone()).or_insert(0);
                if *count >= MAX_BACKLINKS_PER_TARGET {
                    continue;
                }
                *count += 1;
                total += 1;
                inserted.insert(id.clone());
                tx.prepare_cached(
                    "INSERT INTO backlinks (source_path, target_path, target_block_id, start_line, end_line, matched_text)
                     VALUES (?1, ?2, NULL, 1, 1, NULL)",
                )
                .map_err(|e| e.to_string())?
                .execute(params![source_path, id])
                .map_err(|e| e.to_string())?;
            }
        }
    }

    note_graph_changed();
    Ok(())
}

/// Returns all notes that link to `target_path`, joined with their titles and
/// the line range of each matched mention (for block-level navigation).
pub fn get_incoming_backlinks(
    conn: &Connection,
    target_path: &str,
) -> Result<Vec<BacklinkInfo>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT b.source_path,
                    COALESCE(n.title, b.source_path) AS source_title,
                    b.start_line,
                    b.end_line,
                    b.matched_text
             FROM backlinks b
             LEFT JOIN notes n ON n.id = b.source_path
             WHERE b.target_path = ?1
             ORDER BY source_title COLLATE NOCASE",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map(params![target_path], |row| {
            Ok(BacklinkInfo {
                source_path: row.get(0)?,
                source_title: row.get(1)?,
                start_line: row.get(2)?,
                end_line: row.get(3)?,
                matched_text: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut backlinks = Vec::new();
    for row in rows {
        backlinks.push(row.map_err(|e| e.to_string())?);
    }
    Ok(backlinks)
}

/// Backlinks + applied links for a single active note (lightweight IPC: only
/// the current note's graph edges, never the whole vault).
#[allow(dead_code)]
pub fn get_backlinks_for_note(
    conn: &Connection,
    note_path: &str,
) -> Result<Vec<BacklinkInfo>, String> {
    get_incoming_backlinks(conn, note_path)
}

/// Extracts the target titles of applied `[[wikilink]]`s from a note's body
/// (aliases and `#block` refs stripped), deduplicated. Used to keep the
/// content-free graph in sync during indexing.
pub fn extract_applied_links(content: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for link in crate::knowledge::blocks::wiki_links(content) {
        let target = link.target.trim();
        if target.is_empty() {
            continue;
        }
        // Note titles are matched case-insensitively, so dedup that way too.
        if !seen.insert(target.to_lowercase()) {
            continue;
        }
        out.push(target.to_string());
    }
    out
}

/// Replaces the applied-link set for `source` in a single transaction.
/// `targets` are the raw target titles extracted from `[[wikilink]]`s.
pub fn update_links_flat(
    conn: &Connection,
    source: &str,
    targets: &[String],
) -> Result<(), String> {
    let tx = begin_immediate(conn)?;
    update_links_flat_in_tx(&tx, source, targets)?;
    tx.commit().map_err(|e| e.to_string())
}

/// `update_links_flat` inside the caller's write transaction.
pub(crate) fn update_links_flat_in_tx(
    conn: &Connection,
    source: &str,
    targets: &[String],
) -> Result<(), String> {
    let tx = conn;
    tx.prepare_cached("DELETE FROM links WHERE source = ?1")
        .map_err(|e| e.to_string())?
        .execute(params![source])
        .map_err(|e| e.to_string())?;

    let mut insert = tx
        .prepare_cached("INSERT OR IGNORE INTO links (source, target) VALUES (?1, ?2)")
        .map_err(|e| e.to_string())?;
    for target in targets {
        insert
            .execute(params![source, target])
            .map_err(|e| e.to_string())?;
    }

    note_graph_changed();
    Ok(())
}

/// Reads the knowledge graph (existing notes + applied-link edges) from SQLite.
/// Existing nodes come from `notes`; edges come from `links`, with both sides
/// resolved to display titles so the frontend needs no file contents.
#[allow(dead_code)]
pub fn get_graph(conn: &Connection) -> Result<GraphPayload, String> {
    // Single read transaction pins nodes + links to one consistent snapshot.
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let payload = crate::resolver::build_graph(&tx, None, None, None)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(payload)
}

/// Accurate, path- and alias-disambiguated graph for a specific vault, with
/// optional `PathRouter` logical remapping for in-flight relocations.
pub fn get_graph_for_vault(
    conn: &Connection,
    vault_id: &str,
    vault_root: Option<&Path>,
    router: Option<&crate::relocation::PathRouter>,
) -> Result<GraphPayload, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let payload = crate::resolver::build_graph(&tx, Some(vault_id), vault_root, router)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(payload)
}

/// Permanently dismisses a link suggestion for a specific note.
pub fn add_denied_link(
    conn: &Connection,
    note_path: &str,
    kind: &str,
    target: &str,
    matched_text: Option<&str>,
) -> Result<(), String> {
    conn.execute(
        "INSERT OR IGNORE INTO denied_links (note_path, kind, target, matched_text)
         VALUES (?1, ?2, ?3, ?4)",
        params![note_path, kind, target, matched_text],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Returns every dismissed suggestion for a note.
pub fn get_denied_links(conn: &Connection, note_path: &str) -> Result<Vec<DeniedLink>, String> {
    let mut stmt = conn
        .prepare("SELECT kind, target, matched_text FROM denied_links WHERE note_path = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![note_path], |row| {
            Ok(DeniedLink {
                kind: row.get(0)?,
                target: row.get(1)?,
                matched_text: row.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut denied = Vec::new();
    for row in rows {
        denied.push(row.map_err(|e| e.to_string())?);
    }
    Ok(denied)
}

/// Removes denied/hidden entries whose underlying link no longer exists, so
/// the Denied/Hidden tabs never show ghosts (e.g. a backlink whose source
/// note was edited or formatted so the match vanished). Semantic dismissals
/// persist by design — dismissing a related note stays dismissed.
///
/// `content` is the active note's body: `None` (note missing/unreadable)
/// means every dismissal for it is stale. Keyword entries are kept only while
/// their matched text still occurs in the body; backlink/outbound/block
/// entries are cross-checked against the live tables.
///
/// Opening the Denied tab reads through here, so nothing is written unless a
/// dismissal is stale, and a database busy with other work is left for later.
pub fn prune_stale_denied_links(
    conn: &Connection,
    note_path: &str,
    content: Option<&str>,
) -> Result<(), String> {
    match prune_denied(conn, note_path, content) {
        Err(e) if is_busy(&e) => Ok(()),
        other => other,
    }
}

/// Whether an error says that someone else holds the database. These are
/// SQLite's own messages for `SQLITE_BUSY`, also `BUSY_SNAPSHOT`, and for
/// `SQLITE_LOCKED`: errors are text by the time most callers see them.
pub(crate) fn is_busy(error: &str) -> bool {
    error.contains("is locked") || error.contains("database is busy")
}

/// The first and the longest pause of background work that found the database
/// busy.
const BUSY_PAUSE_FIRST: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 500 });
const BUSY_PAUSE_MAX: Duration = Duration::from_millis(if cfg!(test) { 40 } else { 30_000 });
/// How often a pause asks whether the work is still wanted.
const BUSY_CHECK_EVERY: Duration = Duration::from_millis(100);

/// Pauses that grow from try to try.
pub(crate) struct Backoff(Duration);

impl Backoff {
    pub(crate) fn new() -> Self {
        Self(BUSY_PAUSE_FIRST)
    }

    pub(crate) fn reset(&mut self) {
        self.0 = BUSY_PAUSE_FIRST;
    }

    /// Waits for the next try; `false` when the work is no longer wanted.
    pub(crate) fn wait(&mut self, keep_going: &dyn Fn() -> bool) -> bool {
        let until = Instant::now() + self.0;
        self.0 = (self.0 * 2).min(BUSY_PAUSE_MAX);
        loop {
            if !keep_going() {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(BUSY_CHECK_EVERY));
        }
    }
}

/// Runs background work again for as long as it fails on a busy database and
/// `keep_going` says it is wanted. `work` must be safe to run again: it goes on
/// from what it has committed. Not for commands the user waits for.
pub(crate) fn retry_busy<T>(
    keep_going: &dyn Fn() -> bool,
    mut work: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let mut backoff = Backoff::new();
    loop {
        match work() {
            Err(error) if is_busy(&error) => {
                log::warn!("background work waits for the database: {error}");
                if !backoff.wait(keep_going) {
                    return Err(error);
                }
            }
            done => return done,
        }
    }
}

/// Deletes the dismissals matching `filter`, without a write when there is none.
fn delete_denied(
    conn: &Connection,
    filter: &str,
    values: impl rusqlite::Params + Clone,
) -> Result<(), String> {
    let found: bool = conn
        .prepare_cached(&format!(
            "SELECT EXISTS(SELECT 1 FROM denied_links WHERE {filter})"
        ))
        .and_then(|mut stmt| stmt.query_row(values.clone(), |r| r.get(0)))
        .map_err(|e| e.to_string())?;
    if found {
        conn.prepare_cached(&format!("DELETE FROM denied_links WHERE {filter}"))
            .and_then(|mut stmt| stmt.execute(values))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn prune_denied(conn: &Connection, note_path: &str, content: Option<&str>) -> Result<(), String> {
    match content {
        Some(body) => {
            let mut stmt = conn
                .prepare(
                    "SELECT target, matched_text FROM denied_links
                     WHERE note_path = ?1 AND kind = 'keyword'",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![note_path], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(|e| e.to_string())?;
            let stale: Vec<(String, Option<String>)> = rows
                .filter_map(|r| r.ok())
                .filter(|(_, matched_text)| {
                    !matched_text
                        .as_deref()
                        .map(|mt| body.contains(mt))
                        .unwrap_or(false)
                })
                .collect();
            for (target, matched_text) in stale {
                delete_denied(
                    conn,
                    "note_path = ?1 AND kind = 'keyword' AND target = ?2
                       AND (?3 IS NULL OR matched_text = ?3)",
                    params![note_path, target, matched_text],
                )?;
            }
        }
        None => {
            return delete_denied(conn, "note_path = ?1", params![note_path]);
        }
    }

    // backlink: the source note must still mention this note
    delete_denied(
        conn,
        "note_path = ?1 AND kind = 'backlink'
           AND NOT EXISTS (
             SELECT 1 FROM backlinks b
             WHERE b.source_path = denied_links.target AND b.target_path = ?1
           )",
        params![note_path],
    )?;

    // outbound: the applied link must still exist (target stored by title)
    if let Some((prefix, upper)) = vault_scope_for_path(conn, note_path) {
        delete_denied(
            conn,
            "note_path = ?1 AND kind = 'outbound'
               AND NOT EXISTS (
                 SELECT 1 FROM links l JOIN notes n ON n.id = l.target
                 WHERE l.source = ?1
                   AND n.title = denied_links.target COLLATE NOCASE
                   AND n.id >= ?2 AND n.id < ?3
               )",
            params![note_path, prefix, upper],
        )?;
    } else {
        delete_denied(
            conn,
            "note_path = ?1 AND kind = 'outbound'
               AND NOT EXISTS (
                 SELECT 1 FROM links l JOIN notes n ON n.id = l.target
                 WHERE l.source = ?1
                   AND n.title = denied_links.target COLLATE NOCASE
               )",
            params![note_path],
        )?;
    }

    // block: the block must still exist in the target note
    delete_denied(
        conn,
        "note_path = ?1 AND kind = 'block'
           AND NOT EXISTS (
             SELECT 1 FROM block_embeddings be
             WHERE be.note_id = denied_links.target
               AND be.block_id = denied_links.matched_text
           )
           AND NOT EXISTS (
             SELECT 1 FROM block_vectors_i8 bv
             WHERE bv.note_id = denied_links.target
               AND bv.block_id = denied_links.matched_text
           )",
        params![note_path],
    )
}

/// Un-hides a previously dismissed suggestion. When `kind` or `target` are
/// `None`, every matching row for the note is cleared (used when a link is
/// approved or manually removed so it can be suggested again).
pub fn remove_denied_link(
    conn: &Connection,
    note_path: &str,
    kind: Option<&str>,
    target: Option<&str>,
    matched_text: Option<&str>,
) -> Result<(), String> {
    match (kind, target) {
        (Some(kind), Some(target)) => {
            conn.execute(
                "DELETE FROM denied_links
                 WHERE note_path = ?1 AND kind = ?2 AND target = ?3
                   AND (?4 IS NULL OR matched_text = ?4)",
                params![note_path, kind, target, matched_text],
            )
            .map_err(|e| e.to_string())?;
        }
        (Some(kind), None) => {
            conn.execute(
                "DELETE FROM denied_links WHERE note_path = ?1 AND kind = ?2",
                params![note_path, kind],
            )
            .map_err(|e| e.to_string())?;
        }
        (None, Some(target)) => {
            conn.execute(
                "DELETE FROM denied_links WHERE note_path = ?1 AND target = ?2",
                params![note_path, target],
            )
            .map_err(|e| e.to_string())?;
        }
        (None, None) => {
            conn.execute(
                "DELETE FROM denied_links WHERE note_path = ?1",
                params![note_path],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Serializes an f32 vector to a little-endian byte blob.
fn vector_to_blob(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// Deserializes a little-endian byte blob back into an f32 vector.
fn blob_to_vector(blob: &[u8]) -> Result<Vec<f32>, String> {
    if blob.len() % 4 != 0 {
        return Err("Embedding blob has an invalid length.".to_string());
    }
    Ok(blob
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// Stores (or replaces) the embedding vector for a note.
pub fn save_note_embedding(conn: &Connection, note_id: &str, vector: &[f32]) -> Result<(), String> {
    let blob = vector_to_blob(vector);
    conn.execute(
        "INSERT INTO embeddings (note_id, vector, updated_at) VALUES (?1, ?2, strftime('%s','now'))
         ON CONFLICT(note_id) DO UPDATE SET
            vector = excluded.vector,
            updated_at = excluded.updated_at",
        params![note_id, blob],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Retrieves the stored embedding for a single note, if any.
pub fn get_note_embedding(conn: &Connection, note_id: &str) -> Result<Option<Vec<f32>>, String> {
    let mut stmt = conn
        .prepare("SELECT vector FROM embeddings WHERE note_id = ?1")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map(params![note_id], |row| row.get::<_, Vec<u8>>(0))
        .map_err(|e| e.to_string())?;

    match rows.next() {
        Some(row) => {
            let blob = row.map_err(|e| e.to_string())?;
            Ok(Some(blob_to_vector(&blob)?))
        }
        None => Ok(None),
    }
}

/// Removes the stored embedding for a note. Used when a note's content becomes
/// empty (an empty string embeds to a meaningless token-average vector that
/// cosine-matches *anything*), so it can never be suggested as related again.
pub fn clear_note_embedding(conn: &Connection, note_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM embeddings WHERE note_id = ?1",
        params![note_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Deletes every stored note embedding. Used when the embedding model changes
/// dimension (e.g. a model swap) and all vectors must be regenerated.
#[allow(dead_code)] // public compatibility helper for model-upgrade resets
pub fn clear_all_embeddings(conn: &Connection) -> Result<(), String> {
    conn.execute("DELETE FROM embeddings", [])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Deletes every stored block embedding (see `clear_all_embeddings`).
#[allow(dead_code)] // public compatibility helper for model-upgrade resets
pub fn clear_all_block_embeddings(conn: &Connection) -> Result<(), String> {
    conn.execute("DELETE FROM block_embeddings", [])
        .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM block_vectors_i8", [])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// One stored block row used for representative query-unit selection.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct NoteBlockRow {
    pub text: String,
    pub vector: Vec<f32>,
    pub updated_at: i64,
    pub ordinal: usize,
}

fn markdown_heading_title(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    (!title.is_empty()).then(|| title.to_string())
}

fn is_heading_only_text(text: &str) -> bool {
    let mut saw_heading = false;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if markdown_heading_title(line).is_none() {
            return false;
        }
        saw_heading = true;
    }
    saw_heading
}

const BOILERPLATE_SECTION_TITLES: &[&str] = &[
    "references",
    "external links",
    "see also",
    "further reading",
    "citations",
    "categories",
    "navigation menu",
    "bibliography",
];

/// True for a UI chrome/reference block left over from an older (pre-clean)
/// chunker: bare headings, Wikipedia reference/citation lists, and similar
/// link-only trailing sections must never be chosen as LinkHub query units.
fn is_prose_block(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_heading_only_text(trimmed) {
        return false;
    }
    let non_empty: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if let Some(first) = non_empty.first() {
        if let Some(title) = markdown_heading_title(first) {
            let lower = title.to_lowercase();
            let rest = non_empty.get(1..).unwrap_or(&[]).join(" ");
            let word_count = rest.split_whitespace().count();
            let always_drop = BOILERPLATE_SECTION_TITLES.contains(&lower.as_str());
            // `Notes` / `Sources` are only boilerplate when short/link-list.
            if always_drop || ((lower == "notes" || lower == "sources") && word_count <= 20) {
                return false;
            }
        }
    }
    let non_heading_chars: usize = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && markdown_heading_title(line).is_none())
        .map(|line| line.chars().filter(|c| c.is_alphanumeric()).count())
        .sum();
    non_heading_chars >= 20
}

fn section_key(text: &str) -> Option<String> {
    let headings: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(markdown_heading_title)
        .map(|title| title.to_lowercase())
        .collect();
    (!headings.is_empty()).then(|| headings.join(" > "))
}

/// Picks up to `limit` representative prose chunks from a note: the intro
/// chunk, the first chunk of each distinct heading section, then evenly spread
/// body chunks to fill the budget. Standalone headings, reference lists and
/// trailing boilerplate are skipped; recency never biases selection toward the
/// tail of the note.
pub(crate) fn select_representative_indices_impl(
    texts: &[&str],
    _updated_at: &[i64],
    _ordinals: &[usize],
    limit: usize,
) -> Vec<usize> {
    if texts.is_empty() || limit == 0 {
        return Vec::new();
    }
    let valid: Vec<usize> = (0..texts.len())
        .filter(|&index| is_prose_block(texts[index]))
        .collect();
    if valid.is_empty() {
        return Vec::new();
    }
    let limit = limit.min(valid.len());
    let mut selected: Vec<usize> = Vec::with_capacity(limit);
    let mut seen: HashSet<usize> = HashSet::new();
    let push = |index: usize, selected: &mut Vec<usize>, seen: &mut HashSet<usize>| {
        if selected.len() < limit && seen.insert(index) {
            selected.push(index);
        }
    };
    // 1. Intro / first prose chunk.
    push(valid[0], &mut selected, &mut seen);
    // 2. Section-diverse body chunks (first chunk of each heading section).
    let section_budget = (limit * 3 / 4).max(1);
    let mut seen_sections: HashSet<String> = HashSet::new();
    for &index in &valid {
        if selected.len() >= section_budget {
            break;
        }
        if let Some(section) = section_key(texts[index]) {
            if seen_sections.insert(section) {
                push(index, &mut selected, &mut seen);
            }
        }
    }
    // 3. Evenly spread the remaining budget across the document.
    if selected.len() < limit {
        let total = valid.len();
        for slot in 1..limit {
            if selected.len() >= limit {
                break;
            }
            let position = slot * (total - 1) / (limit - 1).max(1);
            push(valid[position], &mut selected, &mut seen);
        }
        for &index in &valid {
            if selected.len() >= limit {
                break;
            }
            push(index, &mut selected, &mut seen);
        }
    }
    selected.sort_unstable();
    selected
}

#[allow(dead_code)]
fn select_representative_indices(rows: &[NoteBlockRow], limit: usize) -> Vec<usize> {
    let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
    let updated_at: Vec<i64> = rows.iter().map(|row| row.updated_at).collect();
    let ordinals: Vec<usize> = rows.iter().map(|row| row.ordinal).collect();
    select_representative_indices_impl(&texts, &updated_at, &ordinals, limit)
}

/// Stores (or replaces) a single block embedding for a note.
pub fn save_block_embedding(
    conn: &Connection,
    note_id: &str,
    block_id: &str,
    text: &str,
    vector: &[f32],
) -> Result<(), String> {
    let blob = vector_to_blob(vector);
    conn.execute(
        "INSERT INTO block_embeddings (note_id, block_id, text, vector, updated_at)
         VALUES (?1, ?2, ?3, ?4, strftime('%s','now'))
         ON CONFLICT(note_id, block_id) DO UPDATE SET
            text = excluded.text,
            vector = excluded.vector,
            updated_at = excluded.updated_at",
        params![note_id, block_id, text, blob],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Removes every block embedding row for a note (used before re-embedding).
pub fn clear_block_embeddings(conn: &Connection, note_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM block_embeddings WHERE note_id = ?1",
        params![note_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM block_vectors_i8 WHERE note_id = ?1", params![note_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Loads every (block_id, text, vector) row for a single note. Used to reuse
/// embeddings for blocks whose content didn't change between saves, so a small
/// edit to a large note doesn't re-embed (and rewrite) all of its blocks.
pub fn load_block_embeddings_for_note(
    conn: &Connection,
    note_id: &str,
) -> Result<Vec<(String, String, Vec<f32>)>, String> {
    let mut stmt = conn
        .prepare("SELECT block_id, text, vector FROM block_embeddings WHERE note_id = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![note_id], |row| {
            let block_id: String = row.get(0)?;
            let text: String = row.get(1)?;
            let blob: Vec<u8> = row.get(2)?;
            Ok((block_id, text, blob))
        })
        .map_err(|e| e.to_string())?;

    let mut entries = Vec::new();
    for row in rows {
        let (block_id, text, blob) = row.map_err(|e| e.to_string())?;
        entries.push((block_id, text, blob_to_vector(&blob)?));
    }
    Ok(entries)
}

/// Fetches block texts for a set of (note_id, block_id) pairs. Missing pairs
/// are simply absent from the returned map.
pub fn get_block_texts(
    conn: &Connection,
    pairs: &[(String, String)],
) -> Result<std::collections::HashMap<(String, String), String>, String> {
    let mut out = std::collections::HashMap::with_capacity(pairs.len());
    let mut stmt = conn
        .prepare("SELECT text FROM block_embeddings WHERE note_id = ?1 AND block_id = ?2")
        .map_err(|e| e.to_string())?;
    for (note_id, block_id) in pairs {
        let mut rows = stmt
            .query_map(params![note_id, block_id], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        if let Some(Ok(text)) = rows.next() {
            out.insert((note_id.clone(), block_id.clone()), text);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Unified tag rename
// ---------------------------------------------------------------------------

fn frontmatter_end_bytes(content: &str) -> Option<usize> {
    let first_end = content.find('\n')?;
    if content[..first_end].trim_end_matches('\r') != "---" {
        return None;
    }
    let mut offset = first_end + 1;
    for segment in content[offset..].split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        offset += segment.len();
        if line == "---" || line == "..." {
            return Some(offset);
        }
    }
    None
}

fn yaml_scalar(value: &str) -> String {
    let mut chars = value.chars();
    let safe = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

fn yaml_value_to_tag(value: &serde_yaml::Value) -> Option<String> {
    match value {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        serde_yaml::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn split_flow_items(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in inner.chars() {
        if let Some(active) = quote {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            current.push(ch);
        } else if ch == ',' {
            if !current.trim().is_empty() {
                items.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        items.push(current);
    }
    items
}

fn parse_yaml_tag_value(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // YAML treats a leading `#` as a comment and `@` as reserved syntax, but
    // topic tags routinely use `@Physics` / `#physics` in frontmatter. Parse
    // flow lists and those literal forms tolerantly before delegating to YAML.
    if trimmed.starts_with('@') || trimmed.starts_with('#') {
        return parse_yaml_scalar(trimmed).into_iter().collect();
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let inner = &trimmed[1..trimmed.len() - 1];
        return split_flow_items(inner)
            .iter()
            .filter_map(|item| parse_yaml_scalar(item))
            .collect();
    }
    if let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(trimmed) {
        match value {
            serde_yaml::Value::Sequence(items) => items
                .iter()
                .filter_map(yaml_value_to_tag)
                .collect(),
            other => yaml_value_to_tag(&other).into_iter().collect(),
        }
    } else {
        trimmed
            .split(',')
            .map(|part| {
                part.trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string()
            })
            .filter(|part| !part.is_empty())
            .collect()
    }
}

fn parse_yaml_scalar(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('@') || trimmed.starts_with('#') {
        return Some(
            trimmed
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string(),
        );
    }
    if let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(trimmed) {
        if let Some(tag) = yaml_value_to_tag(&value) {
            return Some(tag);
        }
    }
    Some(trimmed.trim_matches(|c| c == '"' || c == '\'').to_string())
}

/// Tolerant fallback for frontmatter `tags:` when the YAML block is not valid
/// (for example unquoted `@Physics` or `#physics` values): extracts inline
/// flow lists and block sequences without rewriting the note.
fn raw_frontmatter_tags(content: &str) -> Vec<String> {
    let Some(end) = frontmatter_end_bytes(content) else {
        return Vec::new();
    };
    let normalized = content[..end].replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let Some(delimiter) = lines.iter().enumerate().skip(1).find_map(|(index, line)| {
        let text = line.trim_end_matches('\r');
        (text == "---" || text == "...").then_some(index)
    }) else {
        return Vec::new();
    };
    let Some(tags_index) = (1..delimiter).find(|&index| {
        let line = lines[index];
        if line.len() != line.trim_start().len() {
            return false;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.starts_with('-') {
            return false;
        }
        trimmed
            .split_once(':')
            .is_some_and(|(key, _)| key.trim() == "tags")
    }) else {
        return Vec::new();
    };
    let Some((_, rest)) = lines[tags_index].split_once(':') else {
        return Vec::new();
    };
    let inline = rest.trim();
    if !inline.is_empty() {
        return parse_yaml_tag_value(inline);
    }
    let mut out = Vec::new();
    let mut cursor = tags_index + 1;
    while cursor < delimiter {
        let trimmed = lines[cursor].trim_start();
        if trimmed.is_empty() {
            cursor += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            if let Some(value) = parse_yaml_scalar(rest) {
                out.push(value);
            }
            cursor += 1;
        } else {
            break;
        }
    }
    out
}

/// Replaces `old_key` with `new_tag` and deduplicates case-insensitively.
/// Returns `(items, changed)`; unchanged when `old_key` is absent.
fn replace_tag_items(items: &[String], old_key: &str, new_tag: &str) -> (Vec<String>, bool) {
    let old_present = items
        .iter()
        .any(|item| tag_key(item).as_deref() == Some(old_key));
    if !old_present {
        return (items.to_vec(), false);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut changed = false;
    for item in items {
        let Some(clean) = normalize_tag(item) else {
            changed = true;
            continue;
        };
        let value = if clean.to_lowercase() == old_key {
            changed = true;
            new_tag.to_string()
        } else {
            clean
        };
        let key = value.to_lowercase();
        if seen.insert(key) {
            out.push(value);
        } else {
            changed = true;
        }
    }
    (out, changed)
}

fn rewrite_frontmatter_tags(frontmatter: &str, old_key: &str, new_tag: &str) -> Option<String> {
    let crlf = frontmatter.contains("\r\n");
    let normalized = frontmatter.replace("\r\n", "\n");
    let mut lines: Vec<String> = normalized.split('\n').map(str::to_string).collect();
    let delimiter = lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| {
            let text = line.trim_end_matches('\r');
            (text == "---" || text == "...").then_some(index)
        })?;
    let tags_index = (1..delimiter).find(|&index| {
        let line = &lines[index];
        if line.len() != line.trim_start().len() {
            return false;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.starts_with('-') {
            return false;
        }
        trimmed
            .split_once(':')
            .is_some_and(|(key, _)| key.trim() == "tags")
    })?;
    let line = lines[tags_index].clone();
    let (_, rest) = line.split_once(':')?;
    let inline = rest.trim();
    if inline.is_empty() {
        // Block sequence: `tags:\n  - a\n  - b`.
        let mut item_indices = Vec::new();
        let mut cursor = tags_index + 1;
        while cursor < delimiter {
            let trimmed = lines[cursor].trim_start();
            if trimmed.starts_with('-') {
                item_indices.push(cursor);
                cursor += 1;
            } else {
                break;
            }
        }
        let items: Vec<String> = item_indices
            .iter()
            .filter_map(|&idx| {
                let trimmed = lines[idx].trim_start();
                parse_yaml_scalar(trimmed.strip_prefix('-').unwrap_or(""))
            })
            .collect();
        let (new_items, changed) = replace_tag_items(&items, old_key, new_tag);
        if !changed {
            return None;
        }
        let indent = item_indices
            .first()
            .map(|&idx| {
                let text = &lines[idx];
                text[..text.len() - text.trim_start().len()].to_string()
            })
            .unwrap_or_else(|| "  ".to_string());
        let mut replacement: Vec<String> = vec!["tags:".to_string()];
        for item in &new_items {
            replacement.push(format!("{indent}- {}", yaml_scalar(item)));
        }
        let end = item_indices.last().copied().unwrap_or(tags_index);
        lines.splice(tags_index..=end, replacement);
    } else {
        let items = parse_yaml_tag_value(inline);
        let (new_items, changed) = replace_tag_items(&items, old_key, new_tag);
        if !changed {
            return None;
        }
        let rendered = if inline.starts_with('[') || new_items.len() != 1 {
            format!(
                "[{}]",
                new_items
                    .iter()
                    .map(|item| yaml_scalar(item))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            yaml_scalar(&new_items[0])
        };
        let key = line.split(':').next().unwrap_or("tags");
        lines[tags_index] = format!("{key}: {rendered}");
    }
    let joined = lines.join("\n");
    Some(if crlf {
        joined.replace('\n', "\r\n")
    } else {
        joined
    })
}

fn rename_inline_tag_mentions(text: &str, old_key: &str, new_tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < text.len() {
        if bytes[i] == b'@' {
            let preceded_by_word_char = text[..i]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_')
                .unwrap_or(false);
            if !preceded_by_word_char {
                let rest = &text[i + 1..];
                let mut iter = rest.char_indices();
                let mut token_end = i + 1;
                if let Some((_, first)) = iter.next() {
                    if first.is_ascii_alphabetic() {
                        token_end = i + 1 + first.len_utf8();
                        for (offset, ch) in iter {
                            if ch.is_alphanumeric() || ch == '_' || ch == '-' {
                                token_end = i + 1 + offset + ch.len_utf8();
                            } else {
                                break;
                            }
                        }
                    }
                }
                if token_end > i + 1 {
                    let token = &text[i + 1..token_end];
                    if token.to_lowercase() == old_key {
                        out.push('@');
                        out.push_str(new_tag);
                        i = token_end;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Rewrites YAML frontmatter `tags:` and inline `@oldTag` mentions in one
/// note. Returns `None` when the note does not carry `old_tag`.
pub fn rewrite_note_tags(content: &str, old_tag: &str, new_tag: &str) -> Option<String> {
    let old_key = tag_key(old_tag)?;
    let new_clean = normalize_tag(new_tag)?;
    if old_key.is_empty() || new_clean.is_empty() {
        return None;
    }
    let (frontmatter_part, body) = match frontmatter_end_bytes(content) {
        Some(end) => (Some(&content[..end]), &content[end..]),
        None => (None, content),
    };
    let fm_new = frontmatter_part.and_then(|fm| {
        rewrite_frontmatter_tags(fm, &old_key, &new_clean).map(|updated| (fm, updated))
    });
    let body_new = rename_inline_tag_mentions(body, &old_key, &new_clean);
    let changed = fm_new.is_some() || body_new != body;
    if !changed {
        return None;
    }
    let mut out = String::with_capacity(content.len() + 8);
    if let Some((_fm, updated)) = fm_new {
        out.push_str(&updated);
    } else if let Some(fm) = frontmatter_part {
        out.push_str(fm);
    }
    out.push_str(&body_new);
    Some(out)
}

fn write_atomic_note(path: &Path, content: &str) -> Result<(), String> {
    crate::purge::check_not_deleting(path)?;
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| "PERSISTENCE: note has no parent directory".to_string())?;
    crate::engine::indexer::suppress_self_write(path, crate::engine::indexer::SELF_WRITE_MASK_MS);
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(content.as_bytes())
        .map_err(|e| e.to_string())?;
    temp.flush().map_err(|e| e.to_string())?;
    temp.persist(path)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Atomically puts `original` back, but only while the file still holds exactly
/// what this rename wrote. Returns whether it restored.
fn restore_note_if_unchanged(path: &Path, written: &str, original: &str) -> Result<bool, String> {
    if std::fs::read_to_string(path).map_err(|e| e.to_string())? != written {
        return Ok(false);
    }
    write_atomic_note(path, original)?;
    Ok(true)
}

use crate::knowledge::operations::UNINDEXED;

const TOPIC_RENAME_CHUNK: usize = 200;
/// Each note of a chunk is rewritten on disk while the mutation lock is held.
const TOPIC_RENAME_LOCKED_CHUNK: usize = 10;

/// Every spelling under which a tag with `key` may be stored. `NOCASE` folds
/// ASCII only, so non-ASCII case variants are collected from the stored names:
/// one representative per `NOCASE` class, by skipping along the tag index.
pub(crate) fn tag_variants(conn: &Connection, key: &str) -> Result<Vec<String>, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let mut variants = vec![key.to_string(), format!("@{key}"), format!("#{key}")];
    let indexed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_tags_name_nocase')",
            [],
            |r| r.get(0),
        )
        .map_err(error)?;
    let mut keep = |name: String| {
        if tag_key(&name).as_deref() == Some(key)
            && !variants.iter().any(|known| known.eq_ignore_ascii_case(&name))
        {
            variants.push(name);
        }
    };
    if indexed {
        let mut next = conn.prepare_cached(TAG_NEXT_NAME_SQL).map_err(error)?;
        let mut last = String::new();
        while let Some(name) = next
            .query_row([&last], |r| r.get::<_, String>(0))
            .optional()
            .map_err(error)?
        {
            keep(name.clone());
            last = name;
        }
    } else {
        // The index is still being built: one pass instead of a scan per name.
        let mut stmt = conn
            .prepare_cached("SELECT DISTINCT tag_name FROM tags")
            .map_err(error)?;
        for name in stmt.query_map([], |r| r.get::<_, String>(0)).map_err(error)? {
            keep(name.map_err(error)?);
        }
    }
    Ok(variants)
}

const TAG_NEXT_NAME_SQL: &str = "SELECT tag_name FROM tags
     WHERE tag_name > ?1 COLLATE NOCASE ORDER BY tag_name COLLATE NOCASE LIMIT 1";

fn vault_path_range(root: &Path) -> (String, String) {
    let root_key = crate::vault_tree::vault_root_key(root);
    let prefix = crate::vault_tree::vault_path_prefix(&root_key);
    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
    (prefix, upper)
}

/// The range start and the cursor are one seek bound: see
/// `indexer::NOTE_IDS_PAGE_SQL`.
pub(crate) const RENAME_PAGE_SQL: &str = "SELECT path FROM knowledge_notes
     WHERE path >= max(?1, ?3) AND path < ?2 AND deleted=0 AND +path > ?3
     ORDER BY path LIMIT 1000";

pub(crate) const TOPIC_TAG_PAGE_SQL: &str =
    "SELECT DISTINCT t.note_id FROM tags t
     WHERE t.tag_name = ?1 COLLATE NOCASE
       AND t.note_id >= max(?2, ?4) AND t.note_id < ?3
       AND +t.note_id > ?4
     ORDER BY t.note_id LIMIT ?5";

fn topic_tag_paths(
    conn: &Connection,
    root: &Path,
    variants: &[String],
    cursor: &str,
    limit: usize,
) -> Result<Vec<String>, String> {
    let (prefix, upper) = vault_path_range(root);
    let mut merged: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for variant in variants {
        let mut stmt = conn
            .prepare_cached(TOPIC_TAG_PAGE_SQL)
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![variant, &prefix, &upper, cursor, limit as i64],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| e.to_string())?;
        for row in rows {
            let path = row.map_err(|e| e.to_string())?;
            if seen.insert(path.clone()) {
                merged.push(path);
            }
        }
    }
    merged.sort();
    merged.truncate(limit);
    Ok(merged)
}

fn note_exists_in_vault(
    conn: &Connection,
    vault_id: &str,
    path: &str,
) -> Result<bool, String> {
    let knowledge_deleted: Option<i64> = conn
        .prepare_cached(
            "SELECT deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2 LIMIT 1",
        )
        .map_err(|e| e.to_string())?
        .query_row(params![vault_id, path], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(deleted) = knowledge_deleted {
        return Ok(deleted == 0);
    }
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)")
        .map_err(|e| e.to_string())?
        .query_row([path], |r| r.get(0))
        .map_err(|e| e.to_string())
}

#[derive(Clone)]
struct TopicRenameJournal {
    id: String,
    old_key: String,
    new_tag: String,
    cursor: Option<String>,
}

fn load_running_topic_journals(
    conn: &Connection,
    vault_id: &str,
) -> Result<Vec<TopicRenameJournal>, String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT id,old_key,new_tag,cursor FROM topic_rename_journal
             WHERE vault_id=?1
               AND state NOT IN ('done','completed','failed','cancelled')
             ORDER BY created_at, id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([vault_id], |row| {
            Ok(TopicRenameJournal {
                id: row.get(0)?,
                old_key: row.get(1)?,
                new_tag: row.get(2)?,
                cursor: row.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn start_topic_journal(
    conn: &Connection,
    vault_id: &str,
    old_key: &str,
    new_tag: &str,
) -> Result<TopicRenameJournal, String> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.prepare_cached(
        "INSERT INTO topic_rename_journal(id,vault_id,old_key,new_tag,cursor,state,created_at)
         VALUES (?1,?2,?3,?4,NULL,'running',unixepoch())",
    )
    .map_err(|e| e.to_string())?
    .execute(params![&id, vault_id, old_key, new_tag])
    .map_err(|e| e.to_string())?;
    Ok(TopicRenameJournal {
        id,
        old_key: old_key.to_string(),
        new_tag: new_tag.to_string(),
        cursor: None,
    })
}

struct TopicRenameChunkOutcome {
    next_cursor: Option<String>,
    done: bool,
    updated: Vec<String>,
    failures: Vec<(String, String)>,
    /// The files were written and the database was too busy for their rows.
    unindexed: bool,
}

struct TopicRenamePlan {
    path: String,
    old_content: String,
    content: String,
    changed: bool,
}

#[cfg(test)]
fn run_topic_rename_chunk(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    journal_id: &str,
    old_key: &str,
    new_tag: &str,
    cursor: Option<&str>,
    chunk_size: usize,
) -> Result<TopicRenameChunkOutcome, String> {
    let variants = tag_variants(conn, old_key)?;
    rename_topic_chunk(
        conn, vault_id, root, journal_id, old_key, &variants, new_tag, cursor, chunk_size,
    )
}

#[allow(clippy::too_many_arguments)]
fn rename_topic_chunk(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    journal_id: &str,
    old_key: &str,
    variants: &[String],
    new_tag: &str,
    cursor: Option<&str>,
    chunk_size: usize,
) -> Result<TopicRenameChunkOutcome, String> {
    let paths = topic_tag_paths(conn, root, variants, cursor.unwrap_or(""), chunk_size)?;
    if paths.is_empty() {
        conn.prepare_cached(
            "UPDATE topic_rename_journal SET state='done', cursor=NULL WHERE id=?1",
        )
        .map_err(|e| e.to_string())?
        .execute([journal_id])
        .map_err(|e| e.to_string())?;
        return Ok(TopicRenameChunkOutcome {
            next_cursor: None,
            done: true,
            updated: Vec::new(),
            failures: Vec::new(),
            unindexed: false,
        });
    }
    let chunk_last = paths.last().cloned().unwrap_or_default();
    let mut prepared: Vec<TopicRenamePlan> = Vec::with_capacity(paths.len());
    let mut failures: Vec<(String, String)> = Vec::new();
    for path in paths {
        if !note_exists_in_vault(conn, vault_id, &path)? {
            continue;
        }
        let content_before = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                failures.push((
                    path.clone(),
                    format!("PERSISTENCE: could not read {path}: {error}"),
                ));
                continue;
            }
        };
        match rewrite_note_tags(&content_before, old_key, new_tag) {
            Some(new_content) if new_content != content_before => {
                match write_atomic_note(Path::new(&path), &new_content) {
                    Ok(()) => prepared.push(TopicRenamePlan {
                        path,
                        old_content: content_before,
                        content: new_content,
                        changed: true,
                    }),
                    Err(error) => failures.push((
                        path.clone(),
                        format!("PERSISTENCE: could not update {path}: {error}"),
                    )),
                }
            }
            _ => {
                // File already carries the new tag (e.g. resuming after a crash
                // before the DB commit): still sync SQLite tags from disk.
                prepared.push(TopicRenamePlan {
                    path,
                    old_content: content_before.clone(),
                    content: content_before,
                    changed: false,
                });
            }
        }
    }
    let mut updated = Vec::new();
    let mut unindexed = false;
    match index_topic_chunk(
        conn,
        vault_id,
        journal_id,
        &chunk_last,
        &prepared,
        &mut updated,
        &mut failures,
    ) {
        Err(error) if is_busy(&error) && !prepared.is_empty() => {
            log::warn!("topic rename: the notes are written and will be indexed later: {error}");
            updated = prepared.into_iter().map(|note| note.path).collect();
            unindexed = true;
        }
        done => done?,
    }
    Ok(TopicRenameChunkOutcome {
        next_cursor: Some(chunk_last),
        done: false,
        updated,
        failures,
        unindexed,
    })
}

/// Indexes the rewritten notes of one chunk and moves the journal past them.
fn index_topic_chunk(
    conn: &Connection,
    vault_id: &str,
    journal_id: &str,
    chunk_last: &str,
    prepared: &[TopicRenamePlan],
    updated: &mut Vec<String>,
    failures: &mut Vec<(String, String)>,
) -> Result<(), String> {
    if !prepared.is_empty() {
        let mut tx = begin_immediate(conn)?;
        for note in prepared {
            let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
            let result = (|| -> Result<(), String> {
                crate::knowledge::sync_in_tx(&savepoint, vault_id, &note.path, &note.content)
                    .map_err(|e| e.to_string())?;
                let title = Path::new(&note.path)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let aliases = crate::note_properties::list(&note.content, "aliases");
                upsert_note_in_tx(
                    &savepoint,
                    &note.path,
                    &title,
                    &note.path,
                    &aliases,
                )?;
                sync_note_tags_in_tx(&savepoint, &note.path, &note.content)?;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    savepoint.commit().map_err(|e| e.to_string())?;
                    updated.push(note.path.clone());
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    let mut error = error;
                    if note.changed {
                        if let Err(restore) = restore_note_if_unchanged(
                            Path::new(&note.path),
                            &note.content,
                            &note.old_content,
                        ) {
                            error = format!("{error}; could not restore the file: {restore}");
                        }
                    }
                    failures.push((note.path.clone(), error));
                }
            }
        }
        tx.prepare_cached("UPDATE topic_rename_journal SET cursor=?2 WHERE id=?1")
            .map_err(|e| e.to_string())?
            .execute(params![journal_id, chunk_last])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    } else {
        let tx = begin_immediate(conn)?;
        tx.prepare_cached("UPDATE topic_rename_journal SET cursor=?2 WHERE id=?1")
            .map_err(|e| e.to_string())?
            .execute(params![journal_id, chunk_last])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run_topic_journal(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    journal: &TopicRenameJournal,
    lock_per_chunk: bool,
    keep_going: &dyn Fn() -> bool,
) -> Result<(Vec<String>, Vec<(String, String)>), String> {
    let (mut updated, mut failures) = (Vec::new(), Vec::new());
    run_topic_journal_into(
        conn,
        vault_id,
        root,
        journal,
        lock_per_chunk,
        keep_going,
        &mut updated,
        &mut failures,
    )?;
    Ok((updated, failures))
}

/// `run_topic_journal`, keeping what was done when it stops with an error. The
/// error starts with `UNINDEXED` when files are written whose rows are not.
#[allow(clippy::too_many_arguments)]
fn run_topic_journal_into(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    journal: &TopicRenameJournal,
    lock_per_chunk: bool,
    keep_going: &dyn Fn() -> bool,
    updated: &mut Vec<String>,
    failures: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let old_key = tag_key(&journal.old_key).unwrap_or_else(|| journal.old_key.clone());
    let new_tag = normalize_tag(&journal.new_tag).unwrap_or_else(|| journal.new_tag.clone());
    if old_key.is_empty() || new_tag.is_empty() {
        conn.prepare_cached("UPDATE topic_rename_journal SET state='failed' WHERE id=?1")
            .map_err(|e| e.to_string())?
            .execute([&journal.id])
            .map_err(|e| e.to_string())?;
        return Err("INVALID_INPUT: topic rename journal has an empty tag".into());
    }
    let variants = tag_variants(conn, &old_key)?;
    let mut cursor = journal.cursor.clone();
    loop {
        let _lock = if lock_per_chunk {
            match crate::knowledge::operations::lock_writable(conn) {
                // Files of earlier chunks are written: the rest needs the later run.
                Err(error) if is_busy(&error) && !updated.is_empty() => {
                    return Err(format!("{UNINDEXED}: {error}"));
                }
                lock => Some(lock?),
            }
        } else {
            None
        };
        // The journal stays running, so the next open of this vault resumes it.
        if !keep_going() {
            break;
        }
        let chunk = match rename_topic_chunk(
            conn,
            vault_id,
            root,
            &journal.id,
            &old_key,
            &variants,
            &new_tag,
            cursor.as_deref(),
            if lock_per_chunk {
                TOPIC_RENAME_LOCKED_CHUNK
            } else {
                TOPIC_RENAME_CHUNK
            },
        ) {
            // Only the journal is behind; the later run brings it up.
            Err(error) if is_busy(&error) && !updated.is_empty() => {
                return Err(format!("{UNINDEXED}: {error}"));
            }
            chunk => chunk?,
        };
        updated.extend(chunk.updated);
        failures.extend(chunk.failures);
        if chunk.unindexed {
            return Err(format!("{UNINDEXED}: database is locked"));
        }
        if chunk.done {
            break;
        }
        cursor = chunk.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    Ok(())
}

/// Renames the tag, after any rename left unfinished. `later` is called when
/// files are written whose rows the database had no time for.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rename_topic_tag_core(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    old_tag: &str,
    new_tag: &str,
    lock_per_chunk: bool,
    keep_going: &dyn Fn() -> bool,
    updated: &mut Vec<String>,
    failures: &mut Vec<(String, String)>,
    later: &dyn Fn(),
) -> Result<(), String> {
    let old_key =
        tag_key(old_tag).ok_or_else(|| "INVALID_INPUT: oldTag must not be empty".to_string())?;
    let new_clean = normalize_tag(new_tag)
        .ok_or_else(|| "INVALID_INPUT: newTag must not be empty".to_string())?;
    let requested_new_key = new_clean.to_lowercase();
    let mut matched_requested = false;
    for journal in load_running_topic_journals(conn, vault_id)? {
        let journal_old_key = tag_key(&journal.old_key).unwrap_or_else(|| journal.old_key.clone());
        let journal_new_key = tag_key(&journal.new_tag)
            .unwrap_or_else(|| journal.new_tag.to_lowercase());
        let requested = journal_old_key == old_key && journal_new_key == requested_new_key;
        matched_requested |= requested;
        match run_topic_journal_into(
            conn,
            vault_id,
            root,
            &journal,
            lock_per_chunk,
            keep_going,
            updated,
            failures,
        ) {
            Err(error) if error.starts_with(UNINDEXED) => {
                later();
                // An older rename stands in the way of this one.
                return if requested {
                    Ok(())
                } else {
                    Err("database is locked".into())
                };
            }
            done => done?,
        }
    }
    if !matched_requested
        && keep_going()
        && !topic_tag_paths(conn, root, &tag_variants(conn, &old_key)?, "", 1)?.is_empty()
    {
        let journal = start_topic_journal(conn, vault_id, &old_key, &new_clean)?;
        match run_topic_journal_into(
            conn,
            vault_id,
            root,
            &journal,
            lock_per_chunk,
            keep_going,
            updated,
            failures,
        ) {
            Err(error) if error.starts_with(UNINDEXED) => later(),
            done => done?,
        }
    }
    Ok(())
}

fn topic_rename_error(failures: &[(String, String)]) -> Option<String> {
    if failures.is_empty() {
        return None;
    }
    let details = failures
        .iter()
        .take(5)
        .map(|(path, error)| format!("{path}: {error}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some(format!(
        "PERSISTENCE: {} note(s) could not be updated during topic rename: {}",
        failures.len(),
        details
    ))
}

/// Applies a topic-tag rename across every vault note that carries the tag via
/// the tag index, in chunks of 200 with per-chunk transactions and a resumable
/// journal. Returns the updated note paths; per-note failures are reported as
/// an error after the remaining notes were still updated.
#[cfg(test)]
pub fn rename_topic_tag_in_vault(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    old_tag: &str,
    new_tag: &str,
) -> Result<Vec<String>, String> {
    let (mut updated, mut failures) = (Vec::new(), Vec::new());
    rename_topic_tag_core(
        conn, vault_id, root, old_tag, new_tag, false, &|| true, &mut updated, &mut failures, &|| {},
    )?;
    if let Some(error) = topic_rename_error(&failures) {
        return Err(error);
    }
    Ok(updated)
}

pub(crate) fn vault_is_active(app: &tauri::AppHandle, vault_id: &str) -> bool {
    crate::knowledge::current(app).is_ok_and(|scope| scope.vault_id == vault_id)
}

fn emit_topic_rename_resync(
    app: &tauri::AppHandle,
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) {
    use tauri::Emitter;
    let revision: u64 = conn
        .query_row(
            "SELECT COALESCE(revision,0) FROM knowledge_vaults WHERE id=?1",
            [vault_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;
    let payload = crate::scale_events::VaultTreeResync {
        vault_path: crate::vault_tree::normalized_abs(root),
        revision,
        graph_version: current_graph_version(Some(conn)),
        reason: "topic-rename".into(),
    };
    let _ = app.emit(crate::scale_events::VAULT_TREE_RESYNC_CHANNEL, payload);
}

/// Command-facing topic rename: releases the operations lock between chunks
/// and emits a single `vault-tree-resync` (`topic-rename`) when notes changed.
pub(crate) fn rename_topic_tag_in_vault_with_app<A: crate::knowledge::schema::IntoAppHandle>(
    app: A,
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    old_tag: &str,
    new_tag: &str,
) -> Result<Vec<String>, String> {
    let app = app.into_app_handle();
    let still_active = || vault_is_active(&app, vault_id);
    let (mut updated, mut failures) = (Vec::new(), Vec::new());
    // Once files are written, saves are not kept waiting for the database.
    conn.busy_timeout(crate::knowledge::late_index::WRITTEN_WAIT)
        .map_err(|e| e.to_string())?;
    let later = || resume_topic_renames_best_effort(app.clone());
    let result = rename_topic_tag_core(
        conn,
        vault_id,
        root,
        old_tag,
        new_tag,
        true,
        &still_active,
        &mut updated,
        &mut failures,
        &later,
    );
    if !updated.is_empty() {
        emit_topic_rename_resync(&app, conn, vault_id, root);
    }
    result?;
    if let Some(error) = topic_rename_error(&failures) {
        return Err(error);
    }
    Ok(updated)
}

/// Runs the unfinished topic renames of a vault, waiting out a busy database
/// without the mutation lock. Returns whether any note changed, also on error.
pub(crate) fn finish_topic_renames(
    open: &dyn Fn() -> Result<Connection, String>,
    vault_id: &str,
    root: &Path,
    wanted: &dyn Fn() -> bool,
) -> (bool, Result<(), String>) {
    let mut updated = Vec::new();
    // The journal says where a rename is, so another try goes on from there.
    let result = retry_busy(wanted, || {
        let conn = open()?;
        conn.busy_timeout(crate::knowledge::operations::BACKGROUND_WAIT)
            .map_err(|e| e.to_string())?;
        for journal in load_running_topic_journals(&conn, vault_id)? {
            let mut failures = Vec::new();
            run_topic_journal_into(
                &conn,
                vault_id,
                root,
                &journal,
                true,
                wanted,
                &mut updated,
                &mut failures,
            )?;
            if let Some(error) = topic_rename_error(&failures) {
                log::warn!("topic rename resume: {error}");
            }
        }
        Ok(())
    });
    (!updated.is_empty(), result)
}

/// Resumes unfinished topic-rename journals for the active vault on a
/// background thread so a crash between chunks never leaves a half-renamed
/// vault once it is reopened.
pub(crate) fn resume_topic_renames_best_effort<A: crate::knowledge::schema::IntoAppHandle>(
    app: A,
) {
    let app = app.into_app_handle();
    let Ok(scope) = crate::knowledge::current(&app) else {
        return;
    };
    // One run per vault; a call during a run makes it look again.
    static RESUMES: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let resumes = RESUMES.get_or_init(Default::default);
    {
        let mut guard = resumes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(again) = guard.get_mut(&scope.vault_id) {
            *again = true;
            return;
        }
        guard.insert(scope.vault_id.clone(), false);
    }
    std::thread::spawn(move || {
        let wanted = || vault_is_active(&app, &scope.vault_id);
        let open = || crate::db::init_db(&app);
        loop {
            let (changed, result) =
                finish_topic_renames(&open, &scope.vault_id, &scope.root, &wanted);
            if changed {
                if let Ok(conn) = open() {
                    emit_topic_rename_resync(&app, &conn, &scope.vault_id, &scope.root);
                }
            }
            if let Err(error) = result {
                log::warn!("topic rename resume: {error}");
            }
            let mut guard = resumes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.get_mut(&scope.vault_id) {
                Some(again) if *again => *again = false,
                _ => {
                    guard.remove(&scope.vault_id);
                    break;
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Bounded pruning for generated rows
// ---------------------------------------------------------------------------

/// Keeps the last 7 days or newest 1000 events per vault (and always the newest
/// sequence per vault so `knowledge_snapshot` stays monotonic). Deletes in
/// bounded batches with one short transaction per batch.
pub(crate) fn prune_old_events(
    conn: &Connection,
    vault_id: &str,
    batch: usize,
    max_batches: usize,
) -> Result<usize, String> {
    if vault_id.is_empty() {
        return Ok(0);
    }
    let batch = batch.max(1) as i64;
    let cutoff = "unixepoch() - 7*86400";
    let mut removed_total = 0usize;
    for _ in 0..max_batches.max(1) {
        let tx = begin_immediate(conn)?;
        let removed = tx
            .execute(
                &format!(
                    "DELETE FROM knowledge_events
                     WHERE vault_id = ?1 AND sequence IN (
                       SELECT sequence FROM knowledge_events
                       WHERE vault_id = ?1
                         AND sequence < (SELECT COALESCE(MAX(sequence),0) FROM knowledge_events WHERE vault_id = ?1)
                         AND (
                           created_at < {cutoff}
                           OR sequence < COALESCE((
                             SELECT sequence FROM knowledge_events
                             WHERE vault_id = ?1
                             ORDER BY sequence DESC LIMIT 1 OFFSET 999
                           ), 0)
                         )
                       LIMIT ?2
                     )"
                ),
                params![vault_id, batch],
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        removed_total += removed;
        if removed == 0 {
            break;
        }
    }
    Ok(removed_total)
}

const PRUNE_NOTES_PAGE_SQL: &str = "SELECT rowid,id,path FROM knowledge_notes
     WHERE rowid>?2 AND +vault_id=?1 ORDER BY rowid LIMIT ?3";

#[cfg(test)]
pub(crate) fn prune_deleted_blocks(
    conn: &Connection,
    vault_id: &str,
    batch: usize,
    max_batches: usize,
) -> Result<usize, String> {
    let mut pages = 0usize;
    prune_deleted_blocks_while(conn, vault_id, batch, || {
        pages += 1;
        pages <= max_batches.max(1)
    })
    .map(|(removed, _)| removed)
}

/// `maintenance_state` task that records the last finished block pruning.
pub(crate) const PRUNE_BLOCKS_TASK: &str = "prune_blocks";
/// Block pruning walks every note, so it runs at most once per this interval.
pub(crate) const PRUNE_BLOCKS_INTERVAL_SECS: i64 = 24 * 60 * 60;

/// Runs `prune_deleted_blocks_while` for `vault_id` unless it already finished
/// within the last 24 h. Returns `None` when skipped, otherwise
/// `(blocks removed, notes visited)`.
///
/// Only a walk that reaches the end of the vault is recorded as finished: an
/// interrupted run (`keep_going` returned false) leaves the record untouched so
/// the next launch runs it again. A stored time in the future (the clock moved
/// backwards) never counts as recent, so pruning is not disabled by it.
pub(crate) fn prune_deleted_blocks_due(
    conn: &Connection,
    vault_id: &str,
    now: i64,
    notes_per_page: usize,
    mut keep_going: impl FnMut() -> bool,
) -> Result<Option<(usize, usize)>, String> {
    let last_finished: Option<(String, i64)> = conn
        .query_row(
            "SELECT state, updated_at FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![vault_id, PRUNE_BLOCKS_TASK],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((state, at)) = last_finished {
        if state == "done" && now >= at && now - at < PRUNE_BLOCKS_INTERVAL_SECS {
            return Ok(None);
        }
    }
    let mut interrupted = false;
    let result = prune_deleted_blocks_while(conn, vault_id, notes_per_page, || {
        let go = keep_going();
        interrupted |= !go;
        go
    })?;
    if !interrupted {
        conn.execute(
            "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
             VALUES(?1,?2,'done',NULL,?3)
             ON CONFLICT(vault_id,task) DO UPDATE
             SET state='done', cursor=NULL, updated_at=excluded.updated_at",
            params![vault_id, PRUNE_BLOCKS_TASK, now],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(Some(result))
}

/// Deletes old deleted blocks, one transaction per page of notes. Keeps
/// deletions that carry an explicit block anchor (`^anchor`) for anchor
/// recovery and deletions still referenced by a document import source mapping.
///
/// Walks the vault's notes once, `notes_per_page` at a time, until the end or
/// until `keep_going` returns false. Returns `(blocks removed, notes visited)`.
pub(crate) fn prune_deleted_blocks_while(
    conn: &Connection,
    vault_id: &str,
    notes_per_page: usize,
    mut keep_going: impl FnMut() -> bool,
) -> Result<(usize, usize), String> {
    let error = |e: rusqlite::Error| e.to_string();
    let (mut removed, mut visited, mut after) = (0usize, 0usize, 0i64);
    while !vault_id.is_empty() && keep_going() {
        let notes: Vec<(i64, String, String)> = {
            let mut stmt = conn.prepare_cached(PRUNE_NOTES_PAGE_SQL).map_err(error)?;
            let rows = stmt
                .query_map(
                    params![vault_id, after, notes_per_page.max(1) as i64],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(error)?;
            rows.collect::<Result<_, _>>().map_err(error)?
        };
        let Some(last) = notes.last() else {
            break;
        };
        after = last.0;
        visited += notes.len();
        let mut found: Vec<(&str, &str, String)> = Vec::new();
        for (_, note_id, path) in &notes {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT id FROM knowledge_blocks b
                     WHERE note_id=?1 AND deleted=1 AND (anchor IS NULL OR trim(anchor)='')
                       AND NOT EXISTS (SELECT 1 FROM document_block_sources p WHERE p.block_id=b.id)",
                )
                .map_err(error)?;
            let ids: Vec<String> = stmt
                .query_map([note_id], |r| r.get(0))
                .map_err(error)?
                .collect::<Result<_, _>>()
                .map_err(error)?;
            if !ids.is_empty() {
                removed += ids.len();
                let json = serde_json::to_string(&ids).map_err(|e| e.to_string())?;
                found.push((note_id, path, json));
            }
        }
        if found.is_empty() {
            continue;
        }
        let tx = begin_immediate(conn)?;
        let run = |sql: &str, values: &[&dyn rusqlite::ToSql]| {
            tx.prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute(values))
                .map_err(error)
        };
        for (note_id, path, ids) in &found {
            run(
                "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1 AND block_id IN (SELECT value FROM json_each(?2))",
                params![note_id, ids],
            )?;
            run(
                "DELETE FROM block_vectors_i8 WHERE note_id IN (?1,?2) AND block_id IN (SELECT value FROM json_each(?3))",
                params![note_id, path, ids],
            )?;
            for sql in [
                "DELETE FROM knowledge_edges WHERE source_block IN (SELECT value FROM json_each(?1))",
                "DELETE FROM knowledge_edge_targets WHERE source_block IN (SELECT value FROM json_each(?1))",
                "DELETE FROM knowledge_blocks WHERE id IN (SELECT value FROM json_each(?1))",
            ] {
                run(sql, params![ids])?;
            }
        }
        tx.commit().map_err(error)?;
    }
    Ok((removed, visited))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_ddl_error_strips_batch_sql_tails_and_preserves_short_messages() {
        let with_create = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some(
                "no such column: parent_rel in CREATE INDEX IF NOT EXISTS idx_notes_parent_rel ON notes(parent_rel)"
                    .to_string(),
            ),
        );
        assert_eq!(format_ddl_error(with_create), "no such column: parent_rel");

        let with_comment = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("syntax error in \n  -- leading comment\n  CREATE TABLE t(x)".to_string()),
        );
        assert_eq!(format_ddl_error(with_comment), "syntax error");

        let with_alter = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("duplicate column name: x in ALTER TABLE t ADD COLUMN x TEXT".to_string()),
        );
        assert_eq!(format_ddl_error(with_alter), "duplicate column name: x");

        let with_pragma = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("disk I/O error in PRAGMA user_version = 5".to_string()),
        );
        assert_eq!(format_ddl_error(with_pragma), "disk I/O error");

        let plain = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            Some("database is locked".to_string()),
        );
        assert_eq!(format_ddl_error(plain), "database is locked");

        let non_sql_in = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("missing value in user profile".to_string()),
        );
        assert_eq!(
            format_ddl_error(non_sql_in),
            "missing value in user profile"
        );
    }

    #[test]
    fn upgrades_main_v4_database_without_parent_rel_column() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        std::fs::create_dir_all(vault_dir.join("Area").join("Sub")).unwrap();
        let root_key = crate::vault_tree::vault_root_key(&vault_dir);
        let root_note = crate::path_util::path_id(&vault_dir.join("Root.md"));
        let nested_note = crate::path_util::path_id(&vault_dir.join("Area").join("Sub").join("Note.md"));
        let db_path = dir.path().join("prism_vault.db");
        {
            let c = Connection::open(&db_path).unwrap();
            c.execute_batch(
                "CREATE TABLE notes (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    path TEXT NOT NULL,
                    updated_at INTEGER
                 );
                 CREATE TABLE knowledge_vaults (
                    id TEXT PRIMARY KEY,
                    root TEXT NOT NULL UNIQUE,
                    revision INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE knowledge_notes (
                    id TEXT PRIMARY KEY,
                    vault_id TEXT NOT NULL REFERENCES knowledge_vaults(id),
                    path TEXT NOT NULL UNIQUE,
                    title TEXT NOT NULL,
                    hash TEXT NOT NULL,
                    revision INTEGER NOT NULL DEFAULT 1,
                    deleted INTEGER NOT NULL DEFAULT 0,
                    empty_fts_rowid INTEGER,
                    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
                 );
                 CREATE TABLE knowledge_blocks (
                    id TEXT PRIMARY KEY,
                    note_id TEXT NOT NULL REFERENCES knowledge_notes(id),
                    anchor TEXT,
                    text TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    heading_path TEXT NOT NULL,
                    hash TEXT NOT NULL,
                    ordinal INTEGER NOT NULL,
                    start_line INTEGER NOT NULL,
                    end_line INTEGER NOT NULL,
                    source_id TEXT,
                    source_page INTEGER,
                    source_bbox TEXT,
                    fts_rowid INTEGER,
                    deleted INTEGER NOT NULL DEFAULT 0,
                    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
                 );
                 CREATE VIRTUAL TABLE knowledge_fts USING fts5(block_id UNINDEXED, note_id UNINDEXED, title, text, tokenize='unicode61');
                 CREATE TABLE knowledge_edges(source TEXT NOT NULL, source_block TEXT NOT NULL, target_ref TEXT NOT NULL, target_anchor TEXT, start_line INTEGER NOT NULL, PRIMARY KEY(source_block,target_ref,target_anchor));
                 CREATE INDEX knowledge_edges_source ON knowledge_edges(source);
                 CREATE TABLE knowledge_embedding_provenance(path TEXT NOT NULL, kind TEXT NOT NULL, hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(path,kind));
                 CREATE TABLE knowledge_chunk_blocks(note_id TEXT NOT NULL, chunk_id TEXT NOT NULL, block_id TEXT NOT NULL REFERENCES knowledge_blocks(id), input_hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(note_id,chunk_id,block_id));
                 CREATE TABLE knowledge_jobs(id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL, priority INTEGER NOT NULL, state TEXT NOT NULL, progress REAL NOT NULL DEFAULT 0, payload TEXT NOT NULL, dependencies TEXT NOT NULL DEFAULT '[]', cpu_budget INTEGER NOT NULL DEFAULT 1, gpu_budget INTEGER NOT NULL DEFAULT 0, memory_estimate INTEGER NOT NULL DEFAULT 0, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch()), updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
                 CREATE UNIQUE INDEX knowledge_jobs_active ON knowledge_jobs(vault_id,dedup) WHERE state IN ('queued','running','waiting_for_approval');
                 CREATE TABLE knowledge_events(sequence INTEGER PRIMARY KEY AUTOINCREMENT, vault_id TEXT NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
                 CREATE INDEX knowledge_events_vault ON knowledge_events(vault_id,sequence);
                 CREATE TABLE knowledge_operations(id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, tool TEXT NOT NULL, state TEXT NOT NULL, payload TEXT NOT NULL, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
                 CREATE INDEX knowledge_operations_vault ON knowledge_operations(vault_id,created_at);
                 CREATE TABLE knowledge_documents(id TEXT NOT NULL, vault_id TEXT NOT NULL, locator TEXT NOT NULL, PRIMARY KEY(vault_id,id));
                 CREATE TABLE document_revisions(revision TEXT NOT NULL, vault_id TEXT NOT NULL, document_id TEXT NOT NULL, source_hash TEXT NOT NULL, settings TEXT NOT NULL, runtime TEXT NOT NULL, artifact TEXT NOT NULL, artifact_hash TEXT NOT NULL, bytes INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, last_used INTEGER NOT NULL DEFAULT(unixepoch()), PRIMARY KEY(vault_id,revision));
                 CREATE TABLE document_imports(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,job_id TEXT,state TEXT NOT NULL,payload TEXT NOT NULL,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
                 CREATE INDEX document_imports_vault ON document_imports(vault_id,state);
                 CREATE TABLE document_outputs(vault_id TEXT NOT NULL,document_id TEXT NOT NULL,output_key TEXT NOT NULL,note_id TEXT NOT NULL,path TEXT NOT NULL,revision TEXT NOT NULL,fingerprint TEXT NOT NULL,physical_id TEXT NOT NULL,PRIMARY KEY(vault_id,document_id,output_key));
                 CREATE TABLE document_block_sources(block_id TEXT PRIMARY KEY,document_id TEXT NOT NULL,revision TEXT NOT NULL,document_block_id TEXT NOT NULL,content_hash TEXT NOT NULL,location TEXT);
                 CREATE TABLE document_import_batches(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,state TEXT NOT NULL,payload TEXT NOT NULL,error TEXT,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
                 PRAGMA user_version = 4;",
            )
            .unwrap();
            c.execute(
                "INSERT INTO knowledge_vaults(id, root, revision) VALUES ('v1', ?1, 1)",
                params![root_key],
            )
            .unwrap();
            c.execute(
                "INSERT INTO notes(id, title, path, updated_at) VALUES (?1, 'Root', ?1, 100), (?2, 'Note', ?2, 101)",
                params![root_note, nested_note],
            )
            .unwrap();
            c.execute(
                "INSERT INTO knowledge_notes(id, vault_id, path, title, hash) VALUES ('n1', 'v1', ?1, 'Root', 'h1'), ('n2', 'v1', ?2, 'Note', 'h2')",
                params![root_note, nested_note],
            )
            .unwrap();
        }

        let assert_upgraded = |c: &Connection| {
            let idx_sql: String = c
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_notes_parent_rel'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let compact = idx_sql
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("");
            assert!(
                compact.contains("parent_rel,titlecollatenocase,id"),
                "{idx_sql}"
            );

            let note_parent = |id: &str| -> String {
                c.query_row("SELECT parent_rel FROM notes WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
            };
            assert_eq!(note_parent(&root_note), "");
            assert_eq!(note_parent(&nested_note), "Area/Sub");

            let knowledge_parent = |path: &str| -> String {
                c.query_row(
                    "SELECT parent_rel FROM knowledge_notes WHERE vault_id='v1' AND path = ?1",
                    [path],
                    |r| r.get(0),
                )
                .unwrap()
            };
            assert_eq!(knowledge_parent(&root_note), "");
            assert_eq!(knowledge_parent(&nested_note), "Area/Sub");

            let mut stmt = c
                .prepare(
                    "SELECT rel_path, parent_rel, name, direct_folder_count, direct_note_count
                     FROM vault_folders WHERE vault_root = ?1 ORDER BY rel_path",
                )
                .unwrap();
            let folders: Vec<(String, String, String, i64, i64)> = stmt
                .query_map([&root_key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                folders,
                vec![
                    ("Area".to_string(), "".to_string(), "Area".to_string(), 1, 0),
                    (
                        "Area/Sub".to_string(),
                        "Area".to_string(),
                        "Sub".to_string(),
                        0,
                        1
                    ),
                ]
            );
        };

        let db = Database::open(&db_path).expect("v4 upgrade must succeed");
        assert_upgraded(&db.conn);
        drop(db);

        reset_db_init_cache_for_test();
        let reopened = Database::open(&db_path).expect("reopen after v4 upgrade must succeed");
        assert_upgraded(&reopened.conn);
    }

    #[test]
    fn legacy_notes_parent_rel_is_normalized_and_indexes_are_scale_ready() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE notes(id TEXT PRIMARY KEY, title TEXT NOT NULL, path TEXT NOT NULL, updated_at INTEGER, mtime_ns INTEGER, size_bytes INTEGER, parent_rel TEXT);
                 CREATE TABLE aliases(alias TEXT NOT NULL, note_id TEXT NOT NULL, FOREIGN KEY(note_id) REFERENCES notes(id) ON DELETE CASCADE);
                 INSERT INTO notes(id,title,path,updated_at,mtime_ns,size_bytes,parent_rel) VALUES('/vault/a.md','a','/vault/a.md',1,1,1,NULL);
                 INSERT INTO aliases(alias,note_id) VALUES('alias-a','/vault/a.md');",
            )
            .unwrap();
        }
        let database = Database::open(&path).unwrap();
        let c = &database.conn;
        let parent: String = c
            .query_row(
                "SELECT parent_rel FROM notes WHERE id='/vault/a.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent, "");
        let alias_count: i64 = c
            .query_row(
                "SELECT count(*) FROM aliases WHERE note_id='/vault/a.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alias_count, 1);
        let (notnull, dflt): (i64, Option<String>) = c
            .query_row(
                "SELECT \"notnull\", dflt_value FROM pragma_table_info('notes') WHERE name='parent_rel'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(notnull, 1);
        assert_eq!(dflt.as_deref().map(str::trim), Some("''"));
        let idx_sql: String = c
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_notes_parent_rel'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let compact = idx_sql
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("");
        assert!(compact.contains("parent_rel,titlecollatenocase,id"), "{idx_sql}");
        assert!(c
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_notes_id_nocase'",
                [],
                |r| r.get::<_, String>(0),
            )
            .is_ok());
        let k_sql: String = c
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_knowledge_notes_path_nocase'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(k_sql.to_lowercase().contains("vault_id"), "{k_sql}");
        drop(database);
        let reopened = Database::open(&path).unwrap();
        assert_eq!(
            reopened
                .conn
                .query_row(
                    "SELECT parent_rel FROM notes WHERE id='/vault/a.md'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap(),
            ""
        );
    }

    #[test]
    fn runtime_moves_and_deletes_advance_snapshot_without_retargeting_siblings() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, std::path::Path::new("/vault")).unwrap();
        let (id, _) = crate::knowledge::sync(c, &v, "/vault/a/a/n.md", "first note").unwrap();
        let (sibling, _) = crate::knowledge::sync(c, &v, "/vault/ab/n.md", "sibling").unwrap();
        c.execute(
            "INSERT INTO knowledge_embedding_provenance VALUES (?1,'note','hash','model')",
            ["/vault/a/a/n.md"],
        )
        .unwrap();
        rename_folder_paths(c, "/vault/a", "/vault/b").unwrap();
        let path = |id: &str| {
            c.query_row("SELECT path FROM knowledge_notes WHERE id=?1", [id], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
        };
        assert_eq!(path(&id), "/vault/b/a/n.md");
        assert_eq!(path(&sibling), "/vault/ab/n.md");
        assert_eq!(
            c.query_row("SELECT path FROM knowledge_embedding_provenance", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "/vault/b/a/n.md"
        );
        crate::knowledge::move_path(c, "/vault/b/a/n.md", "/vault/b/a/new.md").unwrap();
        assert_eq!(path(&id), "/vault/b/a/new.md");
        crate::knowledge::remove(c, "/vault/b/a/new.md").unwrap();
        crate::knowledge::remove(c, "/vault/b/a/new.md").unwrap();
        assert_eq!(
            c.query_row(
                "SELECT revision FROM knowledge_vaults WHERE id=?1",
                [&v],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            5
        );
        let mut stmt = c
            .prepare("SELECT kind FROM knowledge_events WHERE entity_id=?1 ORDER BY sequence")
            .unwrap();
        let events = stmt
            .query_map([&id], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(events, vec!["note_moved", "note_moved", "note_deleted"]);
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM knowledge_fts WHERE note_id=?1",
                [&id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn reconcile_paths_drops_non_canonical_duplicate_rows() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, std::path::Path::new("/vault")).unwrap();
        let (id, _) = crate::knowledge::sync(c, &v, "/vault/a.md", "canonical").unwrap();

        // Simulate an older build writing the same file under another spelling.
        let stale = "/vault//a.md";
        c.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) \
             VALUES ('stale',?1,?2,'a','stale-hash')",
            params![v, stale],
        )
        .unwrap();
        c.execute(
            "INSERT INTO notes(id,title,path) VALUES (?1,'a',?1)",
            params![stale],
        )
        .unwrap();
        c.execute(
            "INSERT INTO knowledge_embedding_provenance VALUES (?1,'note','hash','model')",
            params![stale],
        )
        .unwrap();
        c.execute(
            "INSERT INTO backlinks(source_path,target_path) VALUES (?1,'target')",
            params![stale],
        )
        .unwrap();

        assert_eq!(crate::knowledge::reconcile_paths(c, &v).unwrap(), 1);

        let paths: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT path FROM knowledge_notes WHERE vault_id=?1 ORDER BY path")
                .unwrap();
            let rows = stmt.query_map([&v], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(paths, vec!["/vault/a.md"]);
        assert_eq!(
            c.query_row("SELECT id FROM knowledge_notes WHERE id=?1", [&id], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            id
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM knowledge_embedding_provenance",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM backlinks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn test_vault_dictionary() {
        let db = Database::open(":memory:").unwrap();
        db.conn
            .execute(
                "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![
                    "note_1",
                    "Artificial Intelligence",
                    "/path/ai.md",
                    12345678i64
                ],
            )
            .unwrap();

        db.conn
            .execute(
                "INSERT INTO aliases (alias, note_id) VALUES (?1, ?2)",
                params!["AI", "note_1"],
            )
            .unwrap();

        let dict = get_vault_dictionary(&db.conn).unwrap();
        assert_eq!(dict.len(), 2);
        assert!(dict.contains(&("note_1".to_string(), "Artificial Intelligence".to_string())));
        assert!(dict.contains(&("note_1".to_string(), "AI".to_string())));
    }

    #[test]
    fn test_upsert_note_replaces_aliases() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(
            &db.conn,
            "n1",
            "Title",
            "/p.md",
            &["A".to_string(), "B".to_string()],
        )
        .unwrap();
        upsert_note(&db.conn, "n1", "Title2", "/p.md", &["C".to_string()]).unwrap();

        let dict = get_vault_dictionary(&db.conn).unwrap();
        assert!(dict.contains(&("n1".to_string(), "Title2".to_string())));
        assert!(dict.contains(&("n1".to_string(), "C".to_string())));
        assert!(!dict.contains(&("n1".to_string(), "A".to_string())));
        assert!(!dict.contains(&("n1".to_string(), "B".to_string())));
    }

    #[test]
    fn test_backlinks_exclude_self_links() {
        let db = Database::open(":memory:").unwrap();
        let mention = LinkMention {
            target_note_id: "note_1".to_string(),
            matched_text: "note_1".to_string(),
            start: 0,
            end: 6,
        };
        update_backlinks(&db.conn, "note_1", &[mention], "some body text").unwrap();

        let backlinks = get_incoming_backlinks(&db.conn, "note_1").unwrap();
        assert!(backlinks.is_empty());
    }

    #[test]
    fn test_incoming_backlinks_with_title() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "src", "Source Note", "/src.md", &[]).unwrap();
        upsert_note(&db.conn, "dst", "Target Note", "/dst.md", &[]).unwrap();

        let mention = LinkMention {
            target_note_id: "dst".to_string(),
            matched_text: "Target Note".to_string(),
            start: 10,
            end: 21,
        };
        update_backlinks(
            &db.conn,
            "src",
            &[mention],
            "line one\nline two\nline three",
        )
        .unwrap();

        let backlinks = get_incoming_backlinks(&db.conn, "dst").unwrap();
        assert_eq!(backlinks.len(), 1);
        assert_eq!(backlinks[0].source_path, "src");
        assert_eq!(backlinks[0].source_title, "Source Note");
        assert_eq!(backlinks[0].matched_text.as_deref(), Some("Target Note"));
        // Offset 10 is past the first newline => line 2; offset 21 => line 3.
        assert_eq!(backlinks[0].start_line, 2);
        assert_eq!(backlinks[0].end_line, 3);
    }

    #[test]
    fn test_applied_wikilinks_create_backlinks() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "src", "Source Note", "/src.md", &[]).unwrap();
        upsert_note(&db.conn, "dst", "Target Note", "/dst.md", &[]).unwrap();

        // Source links to dst via [[wikilink]] only — the mention scanner
        // skips wikilink spans, so the backlink must come from the applied
        // link itself, with a NULL matched_text ("Links to this note").
        // Note ids double as paths in the app, so the resolved target id
        // ("dst") is what the target lookup filters on.
        let content = "See [[Target Note]] for details.\n";
        update_backlinks(&db.conn, "src", &[], content).unwrap();

        let backlinks = get_incoming_backlinks(&db.conn, "dst").unwrap();
        assert_eq!(backlinks.len(), 1);
        assert_eq!(backlinks[0].source_path, "src");
        assert_eq!(backlinks[0].source_title, "Source Note");
        assert_eq!(backlinks[0].matched_text, None);
    }

    #[test]
    fn test_wikilink_backlink_dedupes_against_mention() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "src", "Source Note", "/src.md", &[]).unwrap();
        upsert_note(&db.conn, "dst", "Target Note", "/dst.md", &[]).unwrap();

        // dst is BOTH a plain-text mention and a [[wikilink]]: exactly one
        // backlink row (the mention row wins — it carries the matched text).
        let mention = LinkMention {
            target_note_id: "dst".to_string(),
            matched_text: "Target Note".to_string(),
            start: 0,
            end: 11,
        };
        let content = "Target Note is here: [[Target Note]].\n";
        update_backlinks(&db.conn, "src", &[mention], content).unwrap();

        let backlinks = get_incoming_backlinks(&db.conn, "dst").unwrap();
        assert_eq!(backlinks.len(), 1);
        assert_eq!(backlinks[0].matched_text.as_deref(), Some("Target Note"));
    }

    #[test]
    fn test_extract_applied_links() {
        let content = "See [[Alpha]], [[Beta|alias]] and [[Gamma#^block-1]].\n[[alpha]] again.";
        let links = extract_applied_links(content);
        assert_eq!(
            links,
            vec!["Alpha".to_string(), "Beta".to_string(), "Gamma".to_string()]
        );
    }

    #[test]
    fn test_extract_applied_links_skips_citations() {
        let content = "Fact.[[1]](https://x#cite_note-1) and [[Note 1]](https://x#cite_note-2) plus [[Real Note]] and [[https://example.test]].";
        assert_eq!(
            extract_applied_links(content),
            vec!["Real Note".to_string()]
        );
    }

    #[test]
    fn test_denied_links_scope_by_note() {
        let db = Database::open(":memory:").unwrap();
        add_denied_link(&db.conn, "/a.md", "keyword", "dst", Some("Target Note")).unwrap();
        add_denied_link(&db.conn, "/a.md", "semantic", "/b.md", None).unwrap();

        let for_a = get_denied_links(&db.conn, "/a.md").unwrap();
        assert_eq!(for_a.len(), 2);

        let for_b = get_denied_links(&db.conn, "/b.md").unwrap();
        assert!(for_b.is_empty());

        add_denied_link(&db.conn, "/a.md", "keyword", "dst", Some("Target Note")).unwrap();
        assert_eq!(get_denied_links(&db.conn, "/a.md").unwrap().len(), 2);
    }

    #[test]
    fn test_remove_denied_link() {
        let db = Database::open(":memory:").unwrap();
        add_denied_link(&db.conn, "/a.md", "keyword", "dst", Some("Target Note")).unwrap();
        add_denied_link(&db.conn, "/a.md", "semantic", "/b.md", None).unwrap();

        remove_denied_link(&db.conn, "/a.md", Some("keyword"), Some("dst"), None).unwrap();
        let denied = get_denied_links(&db.conn, "/a.md").unwrap();
        assert_eq!(denied.len(), 1);
        assert_eq!(denied[0].kind, "semantic");

        remove_denied_link(&db.conn, "/a.md", None, None, None).unwrap();
        assert!(get_denied_links(&db.conn, "/a.md").unwrap().is_empty());
    }

    #[test]
    fn test_load_block_embeddings_for_note_round_trip() {
        let db = Database::open(":memory:").unwrap();
        for path in ["/a.md", "/b.md"] {
            db.conn
                .execute(
                    "INSERT INTO notes (id, title, path, updated_at) VALUES (?1, ?2, ?3, 0)",
                    params![path, path, path],
                )
                .unwrap();
        }
        let vec = vec![0.1f32, 0.2, 0.3];
        save_block_embedding(&db.conn, "/a.md", "b1", "First block", &vec).unwrap();
        save_block_embedding(&db.conn, "/a.md", "b2", "Second block", &vec).unwrap();
        // Another note's rows must not leak into the per-note load.
        save_block_embedding(&db.conn, "/b.md", "b1", "Other", &vec).unwrap();

        let rows = load_block_embeddings_for_note(&db.conn, "/a.md").unwrap();
        assert_eq!(rows.len(), 2);
        let by_id: std::collections::HashMap<&str, (&str, &[f32])> = rows
            .iter()
            .map(|(id, text, v)| (id.as_str(), (text.as_str(), v.as_slice())))
            .collect();
        assert_eq!(by_id["b1"].0, "First block");
        assert_eq!(by_id["b2"].0, "Second block");
        assert_eq!(by_id["b1"].1, vec.as_slice());
    }

    #[test]
    fn sync_note_tags_normalizes_and_dedupes_case_insensitively() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "note", "Note", "/vault/note.md", &[]).unwrap();
        sync_note_tags(
            &db.conn,
            "note",
            "---\ntags: [physics, \"@Physics\", \"#PHYSICS\", \"  biology  \"]\n---\nBody @Physics and @PHYSICS and @biology user@example.com",
        )
        .unwrap();
        let mut stmt = db
            .conn
            .prepare("SELECT tag_name FROM tags WHERE note_id='note' ORDER BY tag_name")
            .unwrap();
        let tags: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(tags, vec!["biology".to_string(), "physics".to_string()]);
        let groups = get_topic_groups(&db.conn).unwrap();
        assert_eq!(groups.len(), 2);
        let physics = groups
            .iter()
            .find(|(tag, _)| tag.eq_ignore_ascii_case("physics"))
            .expect("physics group");
        assert_eq!(physics.1.len(), 1);
    }

    #[test]
    fn sync_note_tags_tolerates_unquoted_at_and_hash_in_yaml() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "note", "Note", "/vault/note.md", &[]).unwrap();
        sync_note_tags(
            &db.conn,
            "note",
            "---\ntags: [@Physics, #PHYSICS, physics]\n---\nBody @physics\n",
        )
        .unwrap();
        let mut stmt = db
            .conn
            .prepare("SELECT tag_name FROM tags WHERE note_id='note'")
            .unwrap();
        let tags: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(tags, vec!["Physics".to_string()]);
        // A rewrite handles the same unquoted forms cleanly.
        let updated =
            rewrite_note_tags("---\ntags: [@Physics, #PHYSICS]\n---\n@Physics\n", "@physics", "#physics")
                .unwrap();
        assert!(updated.contains("tags: [physics]"), "{updated}");
        assert!(updated.ends_with("@physics\n"), "{updated}");
    }

    #[test]
    fn sync_note_tags_ignores_scripts_urls_code_and_reserved_at_keywords() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "note", "Note", "/vault/note.md", &[]).unwrap();
        let content = r#"window.WIZ_global_data = {"@context":"http://schema.org","@type":"MusicVideoObject"};
https://www.youtube.com/@kencarson
@keyframes spin { from { opacity: 0; } }
```js
// @faketag
```
Also `@inlinefake`, <script>let x = "@bad";</script>, <style>@media screen {}</style>,
[link](https://example.com/@linktag), www.example.com/@wwwtag, <https://example.com/@autolink>,
email@physics.com, foo/@bar, :@colon, =@equals, [x](@paren)
"#;
        sync_note_tags(&db.conn, "note", content).unwrap();
        let mut stmt = db
            .conn
            .prepare("SELECT tag_name FROM tags WHERE note_id='note' ORDER BY tag_name")
            .unwrap();
        let tags: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(tags.is_empty(), "expected no inline tags, got {tags:?}");
    }

    #[test]
    fn sync_note_tags_keeps_legitimate_inline_and_yaml_tags() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "note", "Note", "/vault/note.md", &[]).unwrap();
        sync_note_tags(
            &db.conn,
            "note",
            "---\ntags: [@Physics, #PHYSICS, \"Computer Science\"]\n---\nBody @physics and @physics-lab and (@research) and [@linked] and email@example.com and foo/@blocked and :@blocked and =@blocked and [x](@blocked)\n",
        )
        .unwrap();
        let mut stmt = db
            .conn
            .prepare("SELECT tag_name FROM tags WHERE note_id='note' ORDER BY lower(tag_name)")
            .unwrap();
        let tags: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let lowered: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
        assert_eq!(
            lowered,
            vec![
                "computer science".to_string(),
                "linked".to_string(),
                "physics".to_string(),
                "physics-lab".to_string(),
                "research".to_string(),
            ],
            "{tags:?}"
        );
        assert!(!lowered.iter().any(|tag| tag == "blocked"));
    }

    #[test]
    fn get_topic_groups_merges_legacy_case_variants() {
        let db = Database::open(":memory:").unwrap();
        upsert_note(&db.conn, "a", "A", "/vault/a.md", &[]).unwrap();
        upsert_note(&db.conn, "b", "B", "/vault/b.md", &[]).unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO tags(note_id, tag_name) VALUES ('a','@Physics');
                 INSERT INTO tags(note_id, tag_name) VALUES ('b','physics');
                 INSERT INTO tags(note_id, tag_name) VALUES ('a','#PHYSICS');",
            )
            .unwrap();
        let groups = get_topic_groups(&db.conn).unwrap();
        assert_eq!(groups.len(), 1, "case variants must collapse: {groups:?}");
        assert_eq!(groups[0].1.len(), 2, "duplicate notes must collapse");
    }

    #[test]
    fn query_selection_covers_intro_sections_and_even_spread_without_reference_bias() {
        let mut rows = Vec::new();
        for index in 0..24 {
            let text = if index == 0 {
                "# Title\nIntro paragraph with enough prose content to stand alone.".to_string()
            } else if index % 5 == 0 {
                format!(
                    "## Section {}\nProse body for section {} with enough characters to matter.",
                    index / 5,
                    index / 5
                )
            } else if index == 22 || index == 23 {
                format!(
                    "## References\n[{}] Reference entry link one. [{}] Reference entry link two.",
                    index, index
                )
            } else {
                format!("Paragraph body number {index} with enough prose content to stand alone.")
            };
            rows.push(NoteBlockRow {
                text,
                vector: vec![index as f32],
                updated_at: if index == 21 { 999 } else { 100 + index as i64 },
                ordinal: index,
            });
        }
        let selected = select_representative_indices(&rows, 16);
        assert_eq!(selected.len(), 16);
        assert!(selected.contains(&0), "intro block");
        for section in [5, 10, 15, 20] {
            assert!(
                selected.contains(&section),
                "section {section}: {selected:?}"
            );
        }
        assert!(
            !selected.contains(&22) && !selected.contains(&23),
            "reference blocks must not be selected: {selected:?}"
        );
        assert!(
            selected.iter().any(|&index| index > 16),
            "spread covers the tail: {selected:?}"
        );
    }

    #[test]
    fn representative_selection_ignores_standalone_headings() {
        let rows = vec![
            NoteBlockRow {
                text: "## Bare heading".into(),
                vector: vec![0.0],
                updated_at: 999,
                ordinal: 0,
            },
            NoteBlockRow {
                text: "A prose paragraph with enough characters to be chosen as a query unit.".into(),
                vector: vec![1.0],
                updated_at: 100,
                ordinal: 1,
            },
            NoteBlockRow {
                text: "Another prose paragraph with enough characters to be chosen as a query unit.".into(),
                vector: vec![2.0],
                updated_at: 101,
                ordinal: 2,
            },
        ];
        let selected = select_representative_indices(&rows, 8);
        assert_eq!(selected, vec![1, 2]);
        assert!(
            select_representative_indices(&rows[..1], 8).is_empty(),
            "heading-only notes have no prose query units"
        );
    }

    #[test]
    fn rewrite_note_tags_merges_yaml_and_inline_mentions() {
        let content = "---\ntitle: X\ntags: [physics, life-sciences, \"Computer Science\"]\n---\n# Body\n@Physics and @physics-lab and email@physics.com\n";
        let updated = rewrite_note_tags(content, "@Physics", "@life-sciences").unwrap();
        assert!(updated.contains("tags: [life-sciences, 'Computer Science']"), "{updated}");
        assert!(updated.contains("@life-sciences and @physics-lab"));
        assert!(updated.contains("email@physics.com"));
        assert!(!updated.contains("@Physics"));
    }

    #[test]
    fn rewrite_note_tags_handles_block_sequence_and_scalar() {
        let block = "---\ntags:\n  - physics\n  - math\n---\nBody @physics\n";
        let updated = rewrite_note_tags(block, "physics", "life-sciences").unwrap();
        assert!(updated.contains("tags:\n  - life-sciences\n  - math"), "{updated}");
        assert!(updated.contains("Body @life-sciences"));
        let scalar = "---\ntags: physics\n---\nNo inline\n";
        let updated = rewrite_note_tags(scalar, "physics", "life-sciences").unwrap();
        assert!(updated.contains("tags: life-sciences"), "{updated}");
        assert!(rewrite_note_tags(scalar, "missing", "other").is_none());
    }

    #[test]
    fn rename_topic_tag_in_vault_updates_files_and_sqlite_tags() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&db.conn, &root).unwrap();
        let write_note = |name: &str, content: &str| -> String {
            let path = crate::path_util::path_id(&root.join(name));
            std::fs::write(&path, content).unwrap();
            crate::knowledge::sync(&db.conn, &vault_id, &path, content).unwrap();
            upsert_note(&db.conn, &path, name.trim_end_matches(".md"), &path, &[]).unwrap();
            sync_note_tags(&db.conn, &path, content).unwrap();
            path
        };
        let a = write_note(
            "a.md",
            "---\ntags: [physics, life-sciences]\n---\nBody @Physics\n",
        );
        let b = write_note("b.md", "---\ntags: [physics]\n---\nBody @physics\n");
        write_note("c.md", "---\ntags: [math]\n---\nUnrelated\n");

        let updated = rename_topic_tag_in_vault(
            &db.conn,
            &vault_id,
            &root,
            "@Physics",
            "#life-sciences",
        )
        .unwrap();
        assert_eq!(updated.len(), 2);
        let a_content = std::fs::read_to_string(&a).unwrap();
        assert!(a_content.contains("tags: [life-sciences]"), "{a_content}");
        assert!(a_content.contains("Body @life-sciences"));
        let b_content = std::fs::read_to_string(&b).unwrap();
        assert!(b_content.contains("tags: [life-sciences]"), "{b_content}");
        assert!(b_content.contains("Body @life-sciences"));

        let groups = get_topic_groups(&db.conn).unwrap();
        assert!(groups.iter().any(|(tag, _)| tag == "life-sciences"));
        assert!(!groups.iter().any(|(tag, _)| tag.eq_ignore_ascii_case("physics")));
        let life = groups
            .iter()
            .find(|(tag, _)| tag == "life-sciences")
            .expect("life-sciences group");
        assert_eq!(life.1.len(), 2);
    }

    #[test]
    fn schema_fast_path_runs_ddl_once_per_path_and_recovers_recreated_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("once.db");

        let db = Database::open(&path).unwrap();
        db.conn.execute_batch("DROP TABLE notes").unwrap();
        drop(db);

        // A cached path only gets per-connection pragmas: the dropped table
        // must not be recreated by schema DDL on the next open.
        let db = Database::open(&path).unwrap();
        assert!(db.conn.prepare("SELECT count(*) FROM notes").is_err());

        // A second fresh open after a cache reset re-runs the full schema.
        drop(db);
        reset_db_init_cache_for_test();
        let db = Database::open(&path).unwrap();
        assert!(db
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
            .is_ok());
        drop(db);

        // Deleting and recreating the file at the same path invalidates the
        // cached initialization so the new file gets its schema back.
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let db = Database::open(&path).unwrap();
        assert!(db
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get::<_, i64>(0))
            .is_ok());
    }

    #[test]
    fn concurrent_opens_of_an_uninitialized_database_have_no_sqlite_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("concurrent.db");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let path = path.clone();
            let barrier = barrier.clone();
            let errors = errors.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                let result = (|| -> Result<(), String> {
                    let db = Database::open(&path)?;
                    let jobs: i64 = db
                        .conn
                        .query_row("SELECT count(*) FROM knowledge_jobs", [], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    let notes: i64 = db
                        .conn
                        .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    assert_eq!(jobs, 0);
                    assert_eq!(notes, 0);
                    Ok(())
                })();
                if let Err(error) = result {
                    errors.lock().unwrap().push(error);
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let errors = errors.lock().unwrap();
        assert!(errors.is_empty(), "concurrent opens failed: {errors:?}");
        assert!(!errors.iter().any(|e| e.to_lowercase().contains("busy")));
    }

    #[test]
    fn connection_settings_are_lightweight_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.db");
        let db = Database::open(&path).unwrap();
        let pragma = |name: &str| -> i64 {
            db.conn
                .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
                .unwrap()
        };
        let cache = pragma("cache_size");
        assert!(cache < 0 && cache >= -16_384, "cache_size={cache}");
        let mmap = pragma("mmap_size");
        assert!(mmap > 0 && mmap <= 256 * 1024 * 1024, "mmap_size={mmap}");
        // File-backed temp store: large sorts and index builds must not sit in RAM.
        assert_eq!(pragma("temp_store"), 0);
        assert!(pragma("journal_size_limit") > 0);
    }

    #[test]
    fn hot_db_queries_use_index_seeks() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let explain = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = c
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap_or_else(|e| panic!("prepare failed for {sql}: {e}"));
            let details = stmt
                .query_map(params, |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            details.join("\n")
        };
        let rename_plan = explain(
            "SELECT id,path FROM knowledge_notes WHERE vault_id=?1 AND hash=?2 LIMIT 2",
            &[&"v", &"h"],
        );
        assert!(
            rename_plan.contains("idx_knowledge_notes_vault_hash"),
            "rename detection must use (vault_id, hash): {rename_plan}"
        );
        let title_plan = explain(
            NOTES_TITLE_SCOPE_SQL,
            &[&"Shared", &"/vault/", &"/vault0"],
        );
        assert!(
            title_plan.contains("SEARCH") && title_plan.contains("idx_notes_title_nocase"),
            "title lookup must seek the NOCASE index: {title_plan}"
        );
        assert!(
            !title_plan.to_uppercase().contains("SCAN NOTES"),
            "title lookup must not scan notes: {title_plan}"
        );
        let id_plan = explain(NOTES_ID_SCOPE_SQL, &[&"id", &"/vault/", &"/vault0"]);
        assert!(id_plan.contains("SEARCH"), "id lookup must seek: {id_plan}");
        let rename_page_plan = explain(
            RENAME_PAGE_SQL,
            &[&"/vault/Area/", &"/vault/Area0", &""],
        );
        assert!(
            rename_page_plan.contains("SEARCH"),
            "folder rename page must seek the path index: {rename_page_plan}"
        );

        for (table, col) in [
            ("knowledge_notes", "path"),
            ("notes", "id"),
            ("notes", "path"),
            ("aliases", "note_id"),
            ("backlinks", "source_path"),
            ("backlinks", "target_path"),
            ("tags", "note_id"),
            ("embeddings", "note_id"),
            ("block_embeddings", "note_id"),
            ("block_vectors_i8", "note_id"),
            ("denied_links", "note_path"),
            ("note_history_base", "note_path"),
            ("note_history_deltas", "note_path"),
            ("resolved_graph_edges", "source"),
            ("knowledge_embedding_provenance", "path"),
        ] {
            let sql = repoint_paths_sql(table, col);
            let plan = explain(&sql, &[&"/vault/Area/", &"/vault/New/", &"/vault/Area0"]);
            assert!(plan.contains("SEARCH"), "{table}.{col} must seek: {plan}");
            assert!(
                !plan.to_uppercase().contains(&format!("SCAN {table}")),
                "{table}.{col} must not scan: {plan}"
            );
        }
    }

    fn insert_path_rows(c: &Connection, vault_id: &str, id: &str, path: &str, title: &str) {
        c.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?4,'h')",
            params![id, vault_id, path, title],
        )
        .unwrap();
        c.execute(
            "INSERT INTO notes(id,title,path,updated_at,parent_rel) VALUES(?1,?2,?3,0,'')",
            params![id, title, path],
        )
        .unwrap();
        c.execute("INSERT INTO aliases(alias,note_id) VALUES('alias',?1)", [id])
            .unwrap();
        c.execute("INSERT INTO tags(note_id,tag_name) VALUES(?1,'tag')", [id])
            .unwrap();
        c.execute("INSERT INTO embeddings(note_id,vector,updated_at) VALUES(?1,x'00000000',0)", [id])
            .unwrap();
        c.execute("INSERT INTO block_embeddings(note_id,block_id,text,vector) VALUES(?1,'b','t',x'00000000')", [id])
            .unwrap();
        c.execute("INSERT INTO block_vectors_i8(note_id,block_id,scale,vector) VALUES(?1,'b',1.0,x'00')", [id])
            .unwrap();
        c.execute("INSERT INTO denied_links(note_path,kind,target) VALUES(?1,'k','t')", [id])
            .unwrap();
        c.execute("INSERT INTO note_history_base(note_path,original_content) VALUES(?1,'x')", [id])
            .unwrap();
        c.execute("INSERT INTO note_history_deltas(note_path,delta_patch) VALUES(?1,'p')", [id])
            .unwrap();
        c.execute("INSERT INTO links(source,target) VALUES(?1,?1)", [id])
            .unwrap();
        c.execute("INSERT INTO resolved_graph_edges(source,target) VALUES(?1,?1)", [id])
            .unwrap();
        c.execute("INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES(?1,'note','h','m')", [id])
            .unwrap();
        c.execute(
            "INSERT INTO graph_node_degree(vault_id,note_id,degree) VALUES(?1,?2,3)",
            params![vault_id, id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO backlinks(source_path,target_path) VALUES(?1,?1)",
            [id],
        )
        .unwrap();
    }

    #[test]
    fn rename_folder_paths_uses_ranges_and_preserves_wildcards_and_siblings() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, Path::new("/vault")).unwrap();
        let paths = [
            "/vault/Area/a.md",
            "/vault/Area 2/b.md",
            "/vault/Area_x/c.md",
            "/vault/Area%x/d.md",
            "/vault/Area%x2/e.md",
            "/vault/AreaX/f.md",
        ];
        for (index, path) in paths.iter().enumerate() {
            insert_path_rows(c, &v, path, path, &format!("T{index}"));
        }
        rename_folder_paths(c, "/vault/Area", "/vault/Archive/Area").unwrap();
        let current: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT path FROM knowledge_notes ORDER BY path")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert!(current.contains(&"/vault/Archive/Area/a.md".to_string()), "{current:?}");
        for untouched in [
            "/vault/Area 2/b.md",
            "/vault/Area_x/c.md",
            "/vault/Area%x/d.md",
            "/vault/Area%x2/e.md",
            "/vault/AreaX/f.md",
        ] {
            assert!(current.contains(&untouched.to_string()), "{untouched} moved: {current:?}");
        }
        rename_folder_paths(c, "/vault/Area_x", "/vault/Area_y").unwrap();
        rename_folder_paths(c, "/vault/Area%x", "/vault/Moved%x").unwrap();
        let current: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT path FROM knowledge_notes ORDER BY path")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        for expected in [
            "/vault/Archive/Area/a.md",
            "/vault/Area 2/b.md",
            "/vault/Area_y/c.md",
            "/vault/Moved%x/d.md",
            "/vault/Area%x2/e.md",
            "/vault/AreaX/f.md",
        ] {
            assert!(current.contains(&expected.to_string()), "missing {expected}: {current:?}");
        }
        // Every path-keyed table followed the wildcard rename for id3 only.
        let mappings: Vec<(&str, &str)> = vec![
            ("notes", "id"),
            ("notes", "path"),
            ("aliases", "note_id"),
            ("tags", "note_id"),
            ("embeddings", "note_id"),
            ("block_embeddings", "note_id"),
            ("block_vectors_i8", "note_id"),
            ("denied_links", "note_path"),
            ("note_history_base", "note_path"),
            ("note_history_deltas", "note_path"),
            ("links", "source"),
            ("links", "target"),
            ("resolved_graph_edges", "source"),
            ("resolved_graph_edges", "target"),
            ("knowledge_embedding_provenance", "path"),
            ("graph_node_degree", "note_id"),
            ("backlinks", "source_path"),
            ("backlinks", "target_path"),
        ];
        let old_path = "/vault/Area%x/d.md";
        let new_path = "/vault/Moved%x/d.md";
        for (table, col) in mappings {
            let count: i64 = c
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE {col}=?1"),
                    [old_path],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "{table}.{col} still holds old path {old_path}");
            let count: i64 = c
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE {col}=?1"),
                    [new_path],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(count >= 1, "{table}.{col} missing new path {new_path}");
        }
    }

    #[test]
    fn backlinks_scope_title_lookup_to_the_active_vault() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        crate::knowledge::vault(c, Path::new("/vault-a")).unwrap();
        crate::knowledge::vault(c, Path::new("/vault-b")).unwrap();
        upsert_note(c, "/vault-a/one/Shared.md", "Shared", "/vault-a/one/Shared.md", &[]).unwrap();
        upsert_note(c, "/vault-a/two/Shared.md", "Shared", "/vault-a/two/Shared.md", &[]).unwrap();
        upsert_note(c, "/vault-a/src.md", "Source", "/vault-a/src.md", &[]).unwrap();
        upsert_note(c, "/vault-b/shared.md", "Shared", "/vault-b/shared.md", &[]).unwrap();
        update_backlinks(c, "/vault-a/src.md", &[], "See [[Shared]]").unwrap();
        let mut stmt = c
            .prepare("SELECT target_path FROM backlinks WHERE source_path='/vault-a/src.md' ORDER BY target_path")
            .unwrap();
        let targets: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            targets,
            vec![
                "/vault-a/one/Shared.md".to_string(),
                "/vault-a/two/Shared.md".to_string()
            ]
        );
        let mention = LinkMention {
            target_note_id: "/vault-b/shared.md".to_string(),
            matched_text: "shared".to_string(),
            start: 0,
            end: 6,
        };
        update_backlinks(c, "/vault-a/src.md", &[mention], "shared body").unwrap();
        let count: i64 = c
            .query_row(
                "SELECT count(*) FROM backlinks WHERE target_path LIKE '/vault-b/%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "cross-vault mention must not create a backlink");
    }

    #[test]
    fn sync_edge_targets_vectors_and_degree_are_maintained_and_cleaned() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, Path::new("/vault")).unwrap();
        let path = "/vault/a.md";
        let (id, _) = crate::knowledge::sync(c, &v, path, "See [[Target One]] and [[Target Two#^a]]").unwrap();
        let keys: Vec<(String, String, String)> = {
            let mut stmt = c
                .prepare("SELECT source_block,target_ref,target_key FROM knowledge_edge_targets ORDER BY target_key")
                .unwrap();
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert!(keys.iter().all(|(_, _, key)| key.starts_with("target ")));
        assert!(keys.iter().any(|(_, reference, _)| reference == "Target Two"));
        c.execute(
            "INSERT INTO block_vectors_i8(note_id,block_id,scale,vector) VALUES(?1,'b',1.0,x'00')",
            [&id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO graph_node_degree(vault_id,note_id,degree) VALUES(?1,?2,4)",
            params![v, &id],
        )
        .unwrap();
        crate::knowledge::sync(c, &v, path, "No links now").unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_edge_targets", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_edges", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        crate::knowledge::sync(c, &v, path, "See [[Target Three]]").unwrap();
        crate::knowledge::remove(c, path).unwrap();
        for table in ["knowledge_edge_targets", "knowledge_edges", "block_vectors_i8", "graph_node_degree"] {
            assert_eq!(
                c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                0,
                "{table} not cleaned on remove"
            );
        }
    }

    #[test]
    fn pruning_keeps_anchors_document_sources_interrupted_jobs_and_latest_events() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, Path::new("/vault")).unwrap();
        let path = "/vault/a.md";
        let (id, _) = crate::knowledge::sync(c, &v, path, "Block one\n\nBlock two").unwrap();
        let block_ids: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT id FROM knowledge_blocks WHERE note_id=?1 ORDER BY ordinal")
                .unwrap();
            let rows = stmt.query_map([&id], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        // Mark both deleted: one anchored, one plain referenced by a document.
        c.execute(
            "UPDATE knowledge_blocks SET deleted=1, anchor=CASE WHEN id=?2 THEN 'keep' ELSE NULL END WHERE note_id=?1",
            params![&id, &block_ids[0]],
        )
        .unwrap();
        c.execute(
            "INSERT INTO document_block_sources(block_id,document_id,revision,document_block_id,content_hash) VALUES(?1,'d','r','b','h')",
            [&block_ids[1]],
        )
        .unwrap();
        // Add a third deleted anchorless block that should be pruned.
        c.execute(
            "INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,deleted)
             VALUES('prune-me',?1,'gone','paragraph','[]','h',9,1,1,1)",
            [&id],
        )
        .unwrap();
        c.execute("INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES(?1,'prune-me','X',1)", [&id]).unwrap();
        c.execute("INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key) VALUES('prune-me','X',?1,'x')", [&id]).unwrap();
        prune_deleted_blocks(c, &v, 10, 10).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_blocks WHERE id='prune-me'", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_blocks WHERE id=?1 AND deleted=1", [&block_ids[0]], |r| r.get::<_, i64>(0))
                .unwrap(),
            1,
            "anchored deleted block kept"
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_blocks WHERE id=?1 AND deleted=1", [&block_ids[1]], |r| r.get::<_, i64>(0))
                .unwrap(),
            1,
            "document-referenced deleted block kept"
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_edge_targets WHERE source_block='prune-me'", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );

        for sequence in 1..=3000i64 {
            c.execute(
                "INSERT INTO knowledge_events(sequence,vault_id,kind,entity_id,created_at)
                 VALUES(?1,'v','k','e',unixepoch()-30*86400)",
                [sequence],
            )
            .unwrap();
        }
        prune_old_events(c, "v", 500, 10).unwrap();
        let remaining: i64 = c
            .query_row("SELECT count(*) FROM knowledge_events WHERE vault_id='v'", [], |r| r.get(0))
            .unwrap();
        let max_sequence: i64 = c
            .query_row("SELECT max(sequence) FROM knowledge_events WHERE vault_id='v'", [], |r| r.get(0))
            .unwrap();
        assert!(remaining <= 1000, "events were not batched down: {remaining}");
        assert_eq!(max_sequence, 3000);

        for index in 0..1100 {
            c.execute(
                "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,created_at,updated_at)
                 VALUES(?1,'v','INDEX',?1,0,'succeeded','{}',unixepoch()-30*86400,unixepoch()-30*86400)",
                [format!("job{index}")],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload)
             VALUES('keep-interrupted','v','EMBED','k',0,'interrupted','{}')",
            [],
        )
        .unwrap();
        crate::knowledge::jobs::prune_finished_jobs(c, "v", 500, 10).unwrap();
        let jobs: i64 = c
            .query_row("SELECT count(*) FROM knowledge_jobs WHERE vault_id='v' AND state='succeeded'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(jobs, 1000);
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_jobs WHERE id='keep-interrupted'", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn topic_rename_resumes_after_partial_chunk_and_keeps_concurrent_saves() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db_path = dir.path().join("topics.db");
        let (vault_id, paths) = {
            let db = Database::open(&db_path).unwrap();
            let c = &db.conn;
            let vault_id = crate::knowledge::vault(c, &root).unwrap();
            let mut paths = Vec::new();
            for name in ["a.md", "m.md", "z.md"] {
                let path = crate::path_util::path_id(&root.join(name));
                std::fs::write(&path, "---\ntags: [physics]\n---\nBody @Physics\n").unwrap();
                crate::knowledge::sync(c, &vault_id, &path, "---\ntags: [physics]\n---\nBody @Physics\n").unwrap();
                upsert_note(c, &path, name.trim_end_matches(".md"), &path, &[]).unwrap();
                sync_note_tags(c, &path, "---\ntags: [physics]\n---\nBody @Physics\n").unwrap();
                paths.push(path);
            }
            let old_key = tag_key("physics").unwrap();
            let journal = start_topic_journal(c, &vault_id, &old_key, "life-sciences").unwrap();
            let first = run_topic_rename_chunk(
                c,
                &vault_id,
                &root,
                &journal.id,
                &old_key,
                "life-sciences",
                None,
                1,
            )
            .unwrap();
            assert_eq!(first.updated, vec![paths[0].clone()]);
            assert!(!first.done);
            let cursor: String = c
                .query_row(
                    "SELECT cursor FROM topic_rename_journal WHERE id=?1",
                    [&journal.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(cursor, paths[0]);
            (vault_id, paths)
        };
        // Reopen the database (simulating a restart) and save a new note while
        // the rename is still unfinished.
        let db = Database::open(&db_path).unwrap();
        let c = &db.conn;
        let saved_path = crate::path_util::path_id(&root.join("z-saved.md"));
        let saved_content = "---\ntags: [physics]\n---\nFresh body @physics\n";
        std::fs::write(&saved_path, saved_content).unwrap();
        crate::knowledge::sync(c, &vault_id, &saved_path, saved_content).unwrap();
        upsert_note(c, &saved_path, "z-saved", &saved_path, &[]).unwrap();
        sync_note_tags(c, &saved_path, saved_content).unwrap();
        let updated = rename_topic_tag_in_vault(c, &vault_id, &root, "@Physics", "#life-sciences").unwrap();
        assert!(updated.len() >= 3, "{updated:?}");
        for path in paths.iter().chain(std::iter::once(&saved_path)) {
            let content = std::fs::read_to_string(path).unwrap();
            assert!(content.contains("life-sciences"), "{path}: {content}");
            assert!(!content.contains("@Physics") && !content.contains("@physics"), "{path}: {content}");
        }
        assert!(std::fs::read_to_string(&saved_path).unwrap().contains("Fresh body"));
        let state: String = c
            .query_row("SELECT state FROM topic_rename_journal ORDER BY created_at DESC LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "done");
    }

    #[test]
    fn topic_rename_updates_only_active_vault_and_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = std::fs::canonicalize(dir.path()).unwrap();
        let root_b_raw = dir.path().join("vault-b");
        std::fs::create_dir_all(&root_b_raw).unwrap();
        let root_b = std::fs::canonicalize(&root_b_raw).unwrap();
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let va = crate::knowledge::vault(c, &root_a).unwrap();
        let vb = crate::knowledge::vault(c, &root_b).unwrap();
        let write = |vault: &str, root: &Path, name: &str, content: &str| -> String {
            let path = crate::path_util::path_id(&root.join(name));
            std::fs::write(&path, content).unwrap();
            crate::knowledge::sync(c, vault, &path, content).unwrap();
            upsert_note(c, &path, name.trim_end_matches(".md"), &path, &[]).unwrap();
            sync_note_tags(c, &path, content).unwrap();
            path
        };
        let good = write(&va, &root_a, "good.md", "@oldtag body");
        let bad = crate::path_util::path_id(&root_a.join("bad.md"));
        std::fs::create_dir_all(&bad).unwrap();
        c.execute("INSERT INTO notes(id,title,path,updated_at) VALUES(?1,'bad',?1,0)", [&bad]).unwrap();
        c.execute("INSERT INTO tags(note_id,tag_name) VALUES(?1,'oldtag')", [&bad]).unwrap();
        let other = write(&vb, &root_b, "other.md", "@oldtag body");
        let error = rename_topic_tag_in_vault(c, &va, &root_a, "oldtag", "newtag").unwrap_err();
        assert!(error.contains(&bad), "failure should name the note: {error}");
        assert!(std::fs::read_to_string(&good).unwrap().contains("@newtag"));
        assert!(std::fs::read_to_string(&other).unwrap().contains("@oldtag"));
        let other_tags: Vec<String> = {
            let mut stmt = c
                .prepare("SELECT tag_name FROM tags WHERE note_id=?1")
                .unwrap();
            let rows = stmt.query_map([&other], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(other_tags, vec!["oldtag".to_string()]);
    }

    fn topic_note(c: &Connection, vault_id: &str, root: &Path, name: &str, content: &str) -> String {
        let path = crate::path_util::path_id(&root.join(name));
        std::fs::write(&path, content).unwrap();
        crate::knowledge::sync(c, vault_id, &path, content).unwrap();
        upsert_note(c, &path, name.trim_end_matches(".md"), &path, &[]).unwrap();
        sync_note_tags(c, &path, content).unwrap();
        path
    }

    #[test]
    fn topic_rename_finds_non_ascii_case_variants() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, &root).unwrap();
        for (index, (old, stored)) in [
            ("économie", ["Économie", "ÉCONOMIE"]),
            ("экономика", ["Экономика", "ЭКОНОМИКА"]),
            ("İstanbul", ["İstanbul", "İSTANBUL"]),
        ]
        .iter()
        .enumerate()
        {
            let paths: Vec<String> = stored
                .iter()
                .enumerate()
                .map(|(n, tag)| {
                    let content = format!("---\ntags: [{tag}]\n---\nbody\n");
                    topic_note(c, &v, &root, &format!("{index}-{n}.md"), &content)
                })
                .collect();
            let renamed = format!("renamed{index}");
            let updated = rename_topic_tag_in_vault(c, &v, &root, old, &renamed).unwrap();
            assert_eq!(updated.len(), 2, "{old}: {updated:?}");
            for path in paths {
                let content = std::fs::read_to_string(&path).unwrap();
                assert!(content.contains(&renamed), "{old}: {content}");
            }
        }
    }

    #[test]
    fn restoring_after_a_failed_rename_never_overwrites_newer_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.md");
        std::fs::write(&path, "newer text from the user").unwrap();
        assert!(!restore_note_if_unchanged(&path, "renamed", "original").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer text from the user");
        std::fs::write(&path, "renamed").unwrap();
        assert!(restore_note_if_unchanged(&path, "renamed", "original").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    }

    #[test]
    fn topic_rename_stops_between_chunks_when_the_vault_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, &root).unwrap();
        for index in 0..TOPIC_RENAME_CHUNK + 1 {
            topic_note(c, &v, &root, &format!("{index:04}.md"), "@oldtag");
        }
        let journal = start_topic_journal(c, &v, "oldtag", "newtag").unwrap();
        let chunks = std::cell::Cell::new(0);
        let keep_going = || {
            chunks.set(chunks.get() + 1);
            chunks.get() == 1
        };
        let (updated, _) = run_topic_journal(c, &v, &root, &journal, false, &keep_going).unwrap();
        assert_eq!(updated.len(), TOPIC_RENAME_CHUNK);
        assert_eq!(load_running_topic_journals(c, &v).unwrap().len(), 1);
        let journal = load_running_topic_journals(c, &v).unwrap().remove(0);
        let (updated, _) = run_topic_journal(c, &v, &root, &journal, false, &|| true).unwrap();
        assert_eq!(updated.len(), 1);
        assert!(load_running_topic_journals(c, &v).unwrap().is_empty());
    }

    #[test]
    fn prune_deleted_blocks_visits_every_note_once() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        let v = crate::knowledge::vault(c, Path::new("/vault")).unwrap();
        for index in 0..7 {
            let path = format!("/vault/{index}.md");
            crate::knowledge::sync(c, &v, &path, "one\n\ntwo").unwrap();
            crate::knowledge::sync(c, &v, &path, "three").unwrap();
        }
        let (removed, visited) = prune_deleted_blocks_while(c, &v, 1, || true).unwrap();
        assert_eq!(visited, 7);
        assert_eq!(removed, 14);
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_blocks WHERE deleted=1", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    fn deleted_block_fixture(notes: usize) -> (Database, String) {
        let db = Database::open(":memory:").unwrap();
        let v = crate::knowledge::vault(&db.conn, Path::new("/vault")).unwrap();
        for index in 0..notes {
            let path = format!("/vault/{index}.md");
            crate::knowledge::sync(&db.conn, &v, &path, "one\n\ntwo").unwrap();
            crate::knowledge::sync(&db.conn, &v, &path, "three").unwrap();
        }
        (db, v)
    }

    fn prune_row(c: &Connection, vault: &str) -> Option<(String, i64)> {
        c.query_row(
            "SELECT state, updated_at FROM maintenance_state WHERE vault_id=?1 AND task='prune_blocks'",
            params![vault],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn prune_blocks_runs_at_most_once_per_day_per_vault() {
        let (db, v) = deleted_block_fixture(3);
        let c = &db.conn;
        let day = 24 * 60 * 60;
        let first = prune_deleted_blocks_due(c, &v, 1_000_000, 1, || true).unwrap();
        assert_eq!(first, Some((6, 3)));
        // Same day: skipped, even though new deleted blocks exist.
        crate::knowledge::sync(c, &v, "/vault/0.md", "four\n\nfive").unwrap();
        crate::knowledge::sync(c, &v, "/vault/0.md", "six").unwrap();
        assert_eq!(prune_deleted_blocks_due(c, &v, 1_000_000 + 3600, 1, || true).unwrap(), None);
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_blocks WHERE deleted=1", [], |r| r.get::<_, i64>(0)).unwrap(),
            3
        );
        // A day later: runs again and removes the three new deleted blocks.
        let later = prune_deleted_blocks_due(c, &v, 1_000_000 + day, 1, || true).unwrap();
        assert_eq!(later, Some((3, 3)));
    }

    #[test]
    fn interrupted_prune_run_does_not_count_as_finished() {
        let (db, v) = deleted_block_fixture(4);
        let c = &db.conn;
        // Stop after the first page: the walk is incomplete.
        let pages = std::cell::Cell::new(0);
        let stop_after_one = || {
            pages.set(pages.get() + 1);
            pages.get() == 1
        };
        let partial = prune_deleted_blocks_due(c, &v, 1_000_000, 1, stop_after_one).unwrap();
        assert!(matches!(partial, Some((_, 1))));
        assert_eq!(prune_row(c, &v), None, "an interrupted run must not be recorded as done");
        // The next launch is not skipped and finishes the walk.
        let rest = prune_deleted_blocks_due(c, &v, 1_000_060, 1, || true).unwrap();
        assert_eq!(rest, Some((6, 4)));
        assert_eq!(prune_row(c, &v).map(|(state, _)| state), Some("done".to_string()));
    }

    #[test]
    fn prune_blocks_clock_moved_backwards_does_not_disable_it() {
        let (db, v) = deleted_block_fixture(2);
        let c = &db.conn;
        assert!(prune_deleted_blocks_due(c, &v, 1_000_000, 1, || true).unwrap().is_some());
        // The clock jumps back: a stored time in the future must not block pruning.
        assert!(prune_deleted_blocks_due(c, &v, 500_000, 1, || true).unwrap().is_some());
        assert_eq!(prune_row(c, &v).map(|(_, at)| at), Some(500_000));
        // Once the clock is consistent again the normal 24 h rule applies.
        assert_eq!(prune_deleted_blocks_due(c, &v, 500_100, 1, || true).unwrap(), None);
    }

    #[test]
    fn job_pruning_runs_until_nothing_is_left_or_it_is_told_to_stop() {
        let db = Database::open(":memory:").unwrap();
        let c = &db.conn;
        for index in 0..1030 {
            c.execute(
                "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload,created_at)
                 VALUES(?1,'v','INDEX',?1,0,'succeeded','{}',?2)",
                params![format!("job{index:05}"), index],
            )
            .unwrap();
        }
        let mut calls = 0;
        let removed = crate::knowledge::jobs::prune_finished_jobs_while(c, "v", 10, || {
            calls += 1;
            calls <= 1
        })
        .unwrap();
        assert_eq!(removed, 10);
        let removed =
            crate::knowledge::jobs::prune_finished_jobs_while(c, "v", 10, || true).unwrap();
        assert_eq!(removed, 20);
    }

    #[test]
    fn writers_wait_out_an_index_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy.db");
        let db = Database::open(&path).unwrap();
        let v = crate::knowledge::vault(&db.conn, Path::new("/vault")).unwrap();
        // A connection opened before the build keeps its short timeout.
        db.conn.busy_timeout(std::time::Duration::from_millis(20)).unwrap();
        let _building = IndexBuildGuard::new();
        let opened_during = Database::open(&path).unwrap();
        let timeout: i64 = opened_during
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 120_000);
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let blocker_path = path.clone();
        let blocker = std::thread::spawn(move || {
            let c = Connection::open(blocker_path).unwrap();
            c.execute_batch("BEGIN IMMEDIATE").unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(600));
            c.execute_batch("COMMIT").unwrap();
        });
        locked_rx.recv().unwrap();
        crate::knowledge::sync(&db.conn, &v, "/vault/a.md", "saved").unwrap();
        blocker.join().unwrap();
    }

    #[test]
    fn maintenance_and_variant_queries_seek() {
        let db = Database::open(":memory:").unwrap();
        let plan = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let rows = stmt.query_map(values, |r| r.get::<_, String>(3)).unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>().join("\n")
        };
        let names = plan(TAG_NEXT_NAME_SQL, &[&"a"]);
        assert!(names.contains("SEARCH tags") && names.contains("idx_tags_name_nocase"), "{names}");
        let notes = plan(PRUNE_NOTES_PAGE_SQL, &[&"v", &0i64, &500i64]);
        assert!(notes.contains("SEARCH knowledge_notes"), "{notes}");
    }
}

#[cfg(test)]
mod paging_cost_tests {
    use super::*;
    use rusqlite::{params, ToSql};

    /// Rows and SQLite VM steps of one run of a query. Steps count the rows
    /// the query walked over, which the query plan does not show.
    fn cost(c: &Connection, sql: &str, params: &[&dyn ToSql]) -> (usize, i32) {
        let mut stmt = c.prepare(sql).unwrap();
        let mut rows = stmt.query(params).unwrap();
        let mut found = 0;
        while rows.next().unwrap().is_some() {
            found += 1;
        }
        drop(rows);
        (found, stmt.get_status(rusqlite::StatementStatus::VmStep))
    }

    #[track_caller]
    fn same_cost(what: &str, early: (usize, i32), late: (usize, i32)) {
        assert_eq!(early.0, late.0, "{what}: the pages differ in size");
        assert!(early.0 > 0, "{what}: empty page");
        assert!(late.1 * 2 <= early.1 * 3, "{what}: {} steps early, {} late", early.1, late.1);
    }

    const N: usize = 6000;
    const EARLY: usize = 100;
    const LATE: usize = 4800;

    fn note(c: &Connection, path: &str, title: &str, updated: i64) {
        c.execute(
            "INSERT INTO notes(id,title,path,parent_rel) VALUES (?1,?2,?1,'')",
            params![path, title],
        )
        .unwrap();
        c.execute(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,updated_at) VALUES (?1,'v',?1,?2,'h',?3)",
            params![path, title, updated],
        )
        .unwrap();
        c.execute("INSERT INTO tags(note_id,tag_name) VALUES (?1,'topic')", [path])
            .unwrap();
    }

    fn database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("paging.db")).unwrap();
        (dir, db)
    }

    fn path(i: usize) -> String {
        format!("/v/Area/n{i:05}.md")
    }

    #[test]
    fn a_page_costs_the_same_wherever_it_starts() {
        let (_dir, db) = database();
        let c = &db.conn;
        c.execute_batch("PRAGMA foreign_keys=OFF; BEGIN").unwrap();
        for i in 0..N {
            // Titles repeat in the second set below; here they are unique.
            note(c, &path(i), &format!("t{i:05}"), 1000);
        }
        c.execute_batch("COMMIT").unwrap();
        let (lower, upper) = ("/v/Area/", "/v/Area0");
        let (early, late) = (path(EARLY), path(LATE));
        let pair = |sql: &str, of: &dyn Fn(&str) -> (usize, i32)| same_cost(sql, of(&early), of(&late));

        let sql = crate::engine::indexer::NOTE_IDS_PAGE_SQL;
        pair(sql, &|after| cost(c, sql, params![lower, upper, after]));
        let sql = crate::engine::indexer::NOTE_PATHS_PAGE_SQL;
        pair(sql, &|after| cost(c, sql, params!["v", lower, upper, after]));
        pair(RENAME_PAGE_SQL, &|after| cost(c, RENAME_PAGE_SQL, params![lower, upper, after]));
        pair(TOPIC_TAG_PAGE_SQL, &|after| {
            cost(c, TOPIC_TAG_PAGE_SQL, params!["Topic", lower, upper, after, 100])
        });
        let sql = crate::relocation::RELOCATE_PATHS_PAGE_SQL;
        pair(sql, &|after| {
            cost(c, sql, params!["v", "/v/Area", upper, lower, after])
        });

        // Every note has the same `updated_at`, as after a folder rename.
        let id_at = |i: usize| -> String {
            c.query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id='v' ORDER BY updated_at,id LIMIT 1 OFFSET ?1",
                [i as i64],
                |r| r.get(0),
            )
            .unwrap()
        };
        let sql = crate::resolver::CHANGED_NOTES_SQL;
        same_cost(
            sql,
            cost(c, sql, params!["v", 1000, id_at(EARLY), 201]),
            cost(c, sql, params!["v", 1000, id_at(LATE), 201]),
        );

        let title = |i: usize| format!("t{i:05}");
        let sql = crate::study::TITLE_PREFIX_PAGE_SQL;
        same_cost(
            sql,
            cost(c, sql, params!["v", "t", "u", title(EARLY), path(EARLY), 101]),
            cost(c, sql, params!["v", "t", "u", title(LATE), path(LATE), 101]),
        );
        let sql = crate::vault_tree::FOLDER_NOTES_CURSOR_SQL;
        same_cost(
            sql,
            cost(c, sql, params!["", lower, upper, title(EARLY), path(EARLY), 101]),
            cost(c, sql, params!["", lower, upper, title(LATE), path(LATE), 101]),
        );
    }

    #[test]
    fn a_folder_page_costs_the_same_among_equal_titles() {
        let (_dir, db) = database();
        let c = &db.conn;
        c.execute_batch("PRAGMA foreign_keys=OFF; BEGIN").unwrap();
        for i in 0..N {
            note(c, &path(i), "Same", 1000);
        }
        c.execute_batch("COMMIT").unwrap();
        let sql = crate::vault_tree::FOLDER_NOTES_CURSOR_SQL;
        let at = |i: usize| cost(c, sql, params!["", "/v/Area/", "/v/Area0", "Same", path(i), 101]);
        same_cost(sql, at(EARLY), at(LATE));
    }

    /// `Area 2`, `Area-old` and the like sort between a folder and its content.
    #[test]
    fn moving_a_folder_does_not_walk_its_neighbours_for_every_page() {
        let pages = |siblings: usize| {
            let (_dir, db) = database();
            let c = &db.conn;
            c.execute_batch("PRAGMA foreign_keys=OFF; BEGIN").unwrap();
            for i in 0..siblings {
                note(c, &format!("/v/Area {i:05}.md"), "s", 1000);
            }
            for i in 0..300 {
                note(c, &path(i), "t", 1000);
            }
            c.execute_batch("COMMIT").unwrap();
            let sql = crate::relocation::RELOCATE_PATHS_PAGE_SQL;
            let knowledge = cost(c, sql, params!["v", "/v/Area", "/v/Area0", "/v/Area/", path(100)]);
            let sql = crate::relocation::RELOCATE_LEGACY_PAGE_SQL;
            let legacy = cost(c, sql, params!["/v/Area", "/v/Area0", "/v/Area/"]);
            (knowledge, legacy)
        };
        let (alone, crowded) = (pages(0), pages(5000));
        same_cost("knowledge rows", alone.0, crowded.0);
        same_cost("legacy rows", alone.1, crowded.1);
    }

    #[test]
    fn a_page_keeps_the_folder_itself_and_every_later_row() {
        let (_dir, db) = database();
        let c = &db.conn;
        c.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for p in ["/v/Area", "/v/Area 2.md", "/v/Area/", "/v/Area/a.md", "/v/Area/b.md", "/v/AreaB.md"] {
            note(c, p, "t", 1000);
        }
        let list = |sql: &str, params: &[&dyn ToSql]| -> Vec<String> {
            let mut stmt = c.prepare(sql).unwrap();
            let rows = stmt.query_map(params, |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        let (lower, upper) = ("/v/Area/", "/v/Area0");
        let inside = ["/v/Area/", "/v/Area/a.md", "/v/Area/b.md"];
        // The first page holds a row equal to the lower bound.
        let sql = crate::engine::indexer::NOTE_IDS_PAGE_SQL;
        assert_eq!(list(sql, params![lower, upper, ""]), inside);
        assert_eq!(list(sql, params![lower, upper, "/v/Area/"]), inside[1..]);
        // The cursor row is gone, as after a removal.
        assert_eq!(list(sql, params![lower, upper, "/v/Area/a"]), inside[1..]);
        let sql = crate::engine::indexer::NOTE_PATHS_PAGE_SQL;
        assert_eq!(list(sql, params!["v", lower, upper, ""]), inside);
        assert_eq!(list(sql, params!["v", lower, upper, "/v/Area/b.md"]), [""; 0]);
        assert_eq!(list(RENAME_PAGE_SQL, params![lower, upper, ""]), inside);
        assert_eq!(list(TOPIC_TAG_PAGE_SQL, params!["topic", lower, upper, "", 10]), inside);

        let folder = ["/v/Area", "/v/Area/", "/v/Area/a.md", "/v/Area/b.md"];
        let sql = crate::relocation::RELOCATE_PATHS_PAGE_SQL;
        assert_eq!(list(sql, params!["v", "/v/Area", upper, lower, ""]), folder);
        assert_eq!(list(sql, params!["v", "/v/Area", upper, lower, "/v/Area"]), folder[1..]);
        assert_eq!(list(sql, params!["v", "/v/Area", upper, lower, "/v/Area/a.md"]), folder[3..]);
        let sql = crate::relocation::RELOCATE_LEGACY_PAGE_SQL;
        assert_eq!(list(sql, params!["/v/Area", upper, lower]), folder);
    }
}

#[cfg(test)]
mod busy_read_tests {
    use super::*;

    #[test]
    fn dismissed_links_are_read_while_another_connection_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prism.db");
        let db = Database::open(&path).unwrap();
        add_denied_link(&db.conn, "/v/a.md", "keyword", "B", Some("bee")).unwrap();
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();

        let reader = open_database(&path, true).unwrap();
        reader.busy_timeout(Duration::from_millis(20)).unwrap();
        // Nothing stale: no write is attempted.
        prune_stale_denied_links(&reader, "/v/a.md", Some("a bee")).unwrap();
        assert_eq!(get_denied_links(&reader, "/v/a.md").unwrap().len(), 1);
        // Stale: left for later rather than reported.
        prune_stale_denied_links(&reader, "/v/a.md", Some("nothing")).unwrap();
        assert_eq!(get_denied_links(&reader, "/v/a.md").unwrap().len(), 1);

        writer.execute_batch("ROLLBACK").unwrap();
        prune_stale_denied_links(&reader, "/v/a.md", Some("nothing")).unwrap();
        assert!(get_denied_links(&reader, "/v/a.md").unwrap().is_empty());
    }

    /// `is_busy` reads the message, so pin the messages SQLite has.
    #[test]
    fn every_way_sqlite_says_busy_is_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("busy.sqlite");
        let open = || {
            let conn = Connection::open(&file).unwrap();
            conn.busy_timeout(Duration::ZERO).unwrap();
            conn
        };
        let (a, b) = (open(), open());
        a.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x)").unwrap();
        let code = |error: rusqlite::Error| {
            assert!(is_busy(&error.to_string()), "{error}");
            error.sqlite_error().unwrap().extended_code
        };
        a.execute_batch("BEGIN IMMEDIATE").unwrap();
        let busy = code(b.execute_batch("BEGIN IMMEDIATE").unwrap_err());
        assert_eq!(busy, rusqlite::ffi::SQLITE_BUSY);
        a.execute_batch("COMMIT; BEGIN; SELECT count(*) FROM t").unwrap();
        b.execute_batch("INSERT INTO t VALUES(1)").unwrap();
        let snapshot = code(a.execute_batch("INSERT INTO t VALUES(2)").unwrap_err());
        assert_eq!(snapshot, rusqlite::ffi::SQLITE_BUSY_SNAPSHOT);
        a.execute_batch("ROLLBACK").unwrap();
        let mut reading = a.prepare("SELECT x FROM t").unwrap();
        let mut rows = reading.query([]).unwrap();
        rows.next().unwrap();
        let locked = code(a.execute_batch("DROP TABLE t").unwrap_err());
        assert_eq!(locked, rusqlite::ffi::SQLITE_LOCKED);
    }

    #[test]
    fn background_work_is_tried_again_only_while_busy_and_wanted() {
        let mut runs = 0;
        let done = retry_busy(&|| true, || {
            runs += 1;
            if runs < 8 {
                return Err("database is locked".to_string());
            }
            Ok(runs)
        });
        assert_eq!(done, Ok(8));
        let mut runs = 0;
        let failed: Result<(), String> = retry_busy(&|| true, || {
            runs += 1;
            Err("no such table: t".into())
        });
        assert!(failed.is_err());
        assert_eq!(runs, 1);
        let started = Instant::now();
        let left: Result<(), String> = retry_busy(&|| false, || Err("database is locked".into()));
        assert!(left.is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

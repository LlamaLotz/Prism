use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

pub mod chat;
pub mod history;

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
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")
        .map_err(|e| e.to_string())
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

    pub fn get_links_for_note(&self, source: &str) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT target FROM links WHERE source = ?")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([source], |row| row.get(0))
            .map_err(|e| e.to_string())?;

        let mut links = Vec::new();
        for link in rows {
            links.push(link.map_err(|e| e.to_string())?);
        }
        Ok(links)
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

/// Initializes (or connects to) `prism_vault.db` in the app data directory.
pub fn init_db(app_handle: &AppHandle) -> Result<Connection, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    open_database(&data_dir.join(DB_FILENAME), true)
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
                .map_err(|e| e.to_string())?;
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
            .map_err(|e| e.to_string())?;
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
                .map_err(|e| e.to_string())?;
            }
        }
    }

    Ok(())
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        PRAGMA foreign_keys = ON;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA busy_timeout = 5000;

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
        CREATE INDEX IF NOT EXISTS idx_notes_parent_rel
            ON notes(parent_rel, title COLLATE NOCASE, id);
        CREATE INDEX IF NOT EXISTS idx_notes_title_nocase ON notes(title COLLATE NOCASE);
        CREATE INDEX IF NOT EXISTS idx_notes_id_nocase ON notes(id COLLATE NOCASE);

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

        CREATE TABLE IF NOT EXISTS resolved_graph_edges (
            source TEXT NOT NULL,
            target TEXT NOT NULL,
            PRIMARY KEY(source, target)
        );
        CREATE INDEX IF NOT EXISTS idx_resolved_graph_edges_target
            ON resolved_graph_edges(target);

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
    .map_err(|e| e.to_string())?;
    // Additive columns for databases created before scale upgrades.
    ensure_column(conn, "notes", "mtime_ns", "INTEGER")?;
    ensure_column(conn, "notes", "size_bytes", "INTEGER")?;
    ensure_column(conn, "notes", "parent_rel", "TEXT NOT NULL DEFAULT ''")?;
    ensure_notes_parent_rel_schema(conn)?;
    ensure_notes_indexes(conn)?;
    // links/tags are created above, so deferred indexes can run only after them.
    crate::knowledge::schema::create_deferred_indexes_if_small(conn)?;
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
            .map_err(|e| e.to_string())?;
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    sync_note_tags_in_tx(&tx, note_id, content)?;
    tx.commit().map_err(|e| e.to_string())
}

/// `sync_note_tags` inside the caller's write transaction.
pub(crate) fn sync_note_tags_in_tx(
    conn: &Connection,
    note_id: &str,
    content: &str,
) -> Result<(), String> {
    let tx = conn;
    tx.execute("DELETE FROM tags WHERE note_id = ?1", params![note_id])
        .map_err(|e| e.to_string())?;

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
    for tag in ordered {
        tx.execute(
            "INSERT OR IGNORE INTO tags (note_id, tag_name) VALUES (?1, ?2)",
            params![note_id, tag],
        )
        .map_err(|e| e.to_string())?;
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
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
    tx.execute(
        "INSERT INTO notes (id, title, path, updated_at, mtime_ns, size_bytes, parent_rel)
         VALUES (?1, ?2, ?3, strftime('%s','now'), ?4, ?5, COALESCE(?6, ''))
         ON CONFLICT(id) DO UPDATE SET
            title = excluded.title,
            path = excluded.path,
            updated_at = excluded.updated_at,
            mtime_ns = COALESCE(excluded.mtime_ns, notes.mtime_ns),
            size_bytes = COALESCE(excluded.size_bytes, notes.size_bytes),
            parent_rel = CASE WHEN ?6 IS NULL THEN notes.parent_rel ELSE excluded.parent_rel END",
        params![id, title, path, mtime_ns, size_bytes, parent_rel],
    )
    .map_err(|e| e.to_string())?;

    tx.execute("DELETE FROM aliases WHERE note_id = ?1", params![id])
        .map_err(|e| e.to_string())?;

    for alias in aliases {
        let alias = alias.trim();
        if alias.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO aliases (alias, note_id) VALUES (?1, ?2)",
            params![alias, id],
        )
        .map_err(|e| e.to_string())?;
    }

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
    conn.execute(
        "UPDATE knowledge_notes SET
            mtime_ns=COALESCE(?3, mtime_ns),
            size_bytes=COALESCE(?4, size_bytes),
            parent_rel=COALESCE(?5, parent_rel)
         WHERE vault_id=?1 AND path=?2 AND deleted=0",
        params![vault_id, path, mtime_ns, size_bytes, parent_rel],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Re-points every path-keyed row whose id/path starts with `old_prefix` to
/// `new_prefix` (used when a folder is renamed on disk). Runs inside a
/// transaction with FK enforcement off, mirroring the single-file rename in
/// the watcher: notes, aliases, backlinks, applied links, embeddings, block
/// embeddings, tags, denied links and version history all follow the move so
/// semantic/block suggestions and history survive a folder rename.
pub fn rename_folder_paths(
    conn: &Connection,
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")
        .map_err(|e| e.to_string())?;

    // Prefix-match without LIKE (paths can contain `%`/`_`).
    let re_point = |tx: &rusqlite::Transaction, table: &str, col: &str| -> Result<(), String> {
        tx.execute(
            &format!(
                "UPDATE {table} SET {col} = ?2 || substr({col}, length(?1)+1) \
                 WHERE substr({col}, 1, length(?1)) = ?1"
            ),
            params![old_prefix, new_prefix],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    };

    let paths: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT path FROM knowledge_notes WHERE instr(path,?1)=1 AND deleted=0")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&old_prefix], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    for path in paths {
        crate::knowledge::record_path_change(&tx, &path, "note_moved")?;
    }
    tx.execute("UPDATE knowledge_notes SET revision=revision+1,updated_at=unixepoch() WHERE instr(path,?1)=1",[&old_prefix]).map_err(|e|e.to_string())?;
    re_point(&tx, "knowledge_notes", "path")?;
    re_point(&tx, "knowledge_embedding_provenance", "path")?;
    re_point(&tx, "notes", "id")?;
    re_point(&tx, "notes", "path")?;
    re_point(&tx, "aliases", "note_id")?;
    re_point(&tx, "backlinks", "source_path")?;
    re_point(&tx, "backlinks", "target_path")?;
    // `links.source` is a path; `links.target` is a raw title (only re-point
    // it when it happens to carry a path, mirroring the watcher's rename).
    re_point(&tx, "links", "source")?;
    re_point(&tx, "links", "target")?;
    re_point(&tx, "resolved_graph_edges", "source")?;
    re_point(&tx, "resolved_graph_edges", "target")?;
    re_point(&tx, "embeddings", "note_id")?;
    re_point(&tx, "block_embeddings", "note_id")?;
    re_point(&tx, "tags", "note_id")?;
    re_point(&tx, "denied_links", "note_path")?;
    re_point(&tx, "note_history_base", "note_path")?;
    re_point(&tx, "note_history_deltas", "note_path")?;

    tx.execute_batch("PRAGMA foreign_keys = ON")
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    note_graph_changed();
    Ok(())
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;

    {
        let mut stmt = tx
            .prepare("DELETE FROM notes WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let ids: Vec<String> = {
            let mut q = tx
                .prepare("SELECT id FROM notes")
                .map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        };
        for id in ids {
            if !existing.contains(&id) {
                stmt.execute(params![id]).map_err(|e| e.to_string())?;
            }
        }
    }

    {
        let mut stmt = tx
            .prepare("DELETE FROM backlinks WHERE source_path = ?1 OR target_path = ?1")
            .map_err(|e| e.to_string())?;
        let paths: Vec<String> = {
            let mut q = tx
                .prepare(
                    "SELECT DISTINCT source_path FROM backlinks \
                     UNION SELECT DISTINCT target_path FROM backlinks",
                )
                .map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        };
        for p in paths {
            if !existing.contains(&p) {
                stmt.execute(params![p]).map_err(|e| e.to_string())?;
            }
        }
    }

    {
        // `links.target` stores a raw title (not a path) — uncreated notes are
        // legitimately represented as non-existent nodes, so only purge edges
        // whose SOURCE note is gone.
        let mut stmt = tx
            .prepare("DELETE FROM links WHERE source = ?1")
            .map_err(|e| e.to_string())?;
        let sources: Vec<String> = {
            let mut q = tx
                .prepare("SELECT DISTINCT source FROM links")
                .map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        };
        for s in sources {
            if !existing.contains(&s) {
                stmt.execute(params![s]).map_err(|e| e.to_string())?;
            }
        }
    }

    {
        let mut stmt = tx
            .prepare("DELETE FROM denied_links WHERE note_path = ?1")
            .map_err(|e| e.to_string())?;
        let note_paths: Vec<String> = {
            let mut q = tx
                .prepare("SELECT DISTINCT note_path FROM denied_links")
                .map_err(|e| e.to_string())?;
            let rows = q
                .query_map([], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
            out
        };
        for p in note_paths {
            if !existing.contains(&p) {
                stmt.execute(params![p]).map_err(|e| e.to_string())?;
            }
        }
    }

    // Orphan tag rows can survive legacy schemas or manual DB edits; prune any
    // tag whose note is no longer indexed.
    tx.execute("DELETE FROM tags WHERE note_id NOT IN (SELECT id FROM notes)", [])
        .map_err(|e| e.to_string())?;

    tx.commit().map_err(|e| e.to_string())?;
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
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
        tx.execute(
            "INSERT INTO backlinks (source_path, target_path, target_block_id, start_line, end_line, matched_text)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5)",
            params![
                source_path,
                mention.target_note_id,
                start_line,
                end_line,
                mention.matched_text,
            ],
        )
        .map_err(|e| e.to_string())?;
    }

    // Applied [[wikilink]]s are backlinks too: the mention scanner skips
    // wikilink spans (they're already linked), so without this a note that
    // links to another via [[...]] would never appear under the target's
    // backlinks — the "Links to this note" case the UI already renders.
    // Target titles are resolved back to note ids (paths — id == path) via
    // the notes table; `matched_text` stays NULL for these rows.
    {
        let mut resolve = tx
            .prepare("SELECT id FROM notes WHERE lower(title) = lower(?1) OR id = ?1")
            .map_err(|e| e.to_string())?;
        for target in extract_applied_links(content) {
            if total >= MAX_BACKLINKS_PER_NOTE {
                break;
            }
            let ids: Vec<String> = resolve
                .query_map(params![target], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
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
                tx.execute(
                    "INSERT INTO backlinks (source_path, target_path, target_block_id, start_line, end_line, matched_text)
                     VALUES (?1, ?2, NULL, 1, 1, NULL)",
                    params![source_path, id],
                )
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
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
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
    tx.execute("DELETE FROM links WHERE source = ?1", params![source])
        .map_err(|e| e.to_string())?;

    for target in targets {
        tx.execute(
            "INSERT OR IGNORE INTO links (source, target) VALUES (?1, ?2)",
            params![source, target],
        )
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
pub fn prune_stale_denied_links(
    conn: &Connection,
    note_path: &str,
    content: Option<&str>,
) -> Result<(), String> {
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
                conn.execute(
                    "DELETE FROM denied_links
                     WHERE note_path = ?1 AND kind = 'keyword' AND target = ?2
                       AND (?3 IS NULL OR matched_text = ?3)",
                    params![note_path, target, matched_text],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        None => {
            conn.execute(
                "DELETE FROM denied_links WHERE note_path = ?1",
                params![note_path],
            )
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
    }

    // backlink: the source note must still mention this note
    conn.execute(
        "DELETE FROM denied_links
         WHERE note_path = ?1 AND kind = 'backlink'
           AND NOT EXISTS (
             SELECT 1 FROM backlinks b
             WHERE b.source_path = denied_links.target AND b.target_path = ?1
           )",
        params![note_path],
    )
    .map_err(|e| e.to_string())?;

    // outbound: the applied link must still exist (target stored by title)
    conn.execute(
        "DELETE FROM denied_links
         WHERE note_path = ?1 AND kind = 'outbound'
           AND NOT EXISTS (
             SELECT 1 FROM links l JOIN notes n ON n.id = l.target
             WHERE l.source = ?1 AND lower(n.title) = lower(denied_links.target)
           )",
        params![note_path],
    )
    .map_err(|e| e.to_string())?;

    // block: the block must still exist in the target note
    conn.execute(
        "DELETE FROM denied_links
         WHERE note_path = ?1 AND kind = 'block'
           AND NOT EXISTS (
             SELECT 1 FROM block_embeddings be
             WHERE be.note_id = denied_links.target
               AND be.block_id = denied_links.matched_text
           )",
        params![note_path],
    )
    .map_err(|e| e.to_string())?;

    Ok(())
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
fn select_representative_indices_impl(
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

/// One selected representative chunk of a note (text + vector + block id).
#[derive(Debug, Clone)]
pub struct SelectedNoteBlock {
    pub block_id: String,
    pub text: String,
    pub vector: Vec<f32>,
}

/// Returns up to `limit` representative prose chunks (block id, text, vector)
/// for `note_id`: intro, section-diverse body chunks, and evenly spread fill.
pub fn get_representative_block_embeddings(
    conn: &Connection,
    note_id: &str,
    limit: usize,
) -> Result<Vec<SelectedNoteBlock>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT block_id, text, vector, updated_at FROM block_embeddings
             WHERE note_id = ?1 ORDER BY rowid",
        )
        .map_err(|e| e.to_string())?;
    let raw = stmt
        .query_map(params![note_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut rows: Vec<SelectedNoteBlock> = Vec::new();
    let mut updated_at: Vec<i64> = Vec::new();
    let mut ordinals: Vec<usize> = Vec::new();
    for (ordinal, row) in raw.enumerate() {
        let (block_id, text, blob, updated) = row.map_err(|e| e.to_string())?;
        rows.push(SelectedNoteBlock {
            block_id,
            text,
            vector: blob_to_vector(&blob)?,
        });
        updated_at.push(updated.unwrap_or(0));
        ordinals.push(ordinal);
    }
    let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
    let indices = select_representative_indices_impl(&texts, &updated_at, &ordinals, limit);
    Ok(indices
        .into_iter()
        .map(|index| rows[index].clone())
        .collect())
}

/// Returns up to `limit` representative block vectors for `note_id`. Used as
/// topical query units for related-note search.
pub fn get_note_block_vectors(
    conn: &Connection,
    note_id: &str,
    limit: usize,
) -> Result<Vec<Vec<f32>>, String> {
    Ok(get_representative_block_embeddings(conn, note_id, limit)?
        .into_iter()
        .map(|block| block.vector)
        .collect())
}

/// One lexical (FTS5 BM25) candidate note. `score` is SQLite's raw `bm25()`
/// value: smaller (more negative) is a better match.
#[derive(Debug, Clone, PartialEq)]
pub struct Bm25NoteHit {
    pub note_path: String,
    pub score: f64,
}

/// Queries `knowledge_fts` with an `OR` of quoted salient terms/phrases and
/// returns note paths ordered by best (lowest) BM25 score. Rows with an empty
/// query or unsupported FTS schema return an empty list at callers' discretion;
/// SQL failures are surfaced as errors.
pub fn fts_bm25_candidates(
    conn: &Connection,
    terms: &[String],
    exclude_note_id: &str,
    limit: usize,
) -> Result<Vec<Bm25NoteHit>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let filtered: Vec<String> = terms
        .iter()
        .map(|term| term.trim())
        .filter(|term| !term.is_empty() && term.chars().any(|c| c.is_alphanumeric()))
        .take(16)
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    if filtered.is_empty() {
        return Ok(Vec::new());
    }
    let query = filtered.join(" OR ");
    // FTS5 auxiliary functions (bm25) only work in a direct MATCH query, not
    // inside aggregates, so rank block rows in a materialized CTE and fold
    // multiple blocks per note in Rust (first hit per note is its best score).
    let row_limit = limit.saturating_mul(16).clamp(64, 4000) as i64;
    let mut stmt = conn
        .prepare(
            "WITH matches AS MATERIALIZED (
                 SELECT n.path AS note_path,
                        bm25(knowledge_fts, 0, 0, 3, 1) AS relevance
                 FROM knowledge_fts f
                 JOIN knowledge_notes n ON n.id = f.note_id
                 WHERE knowledge_fts MATCH ?1
                   AND n.deleted = 0
                   AND n.path != ?2
                 ORDER BY relevance ASC, note_path ASC
                 LIMIT ?3
             )
             SELECT note_path, relevance FROM matches",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![query, exclude_note_id, row_limit], |row| {
            Ok(Bm25NoteHit {
                note_path: row.get(0)?,
                score: row.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<Bm25NoteHit> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows {
        let hit = row.map_err(|e| e.to_string())?;
        if out.len() >= limit {
            break;
        }
        if seen.insert(hit.note_path.clone()) {
            out.push(hit);
        }
    }
    Ok(out)
}

/// Loads every (note_id, vector) pair stored in the database.
pub fn load_all_embeddings(conn: &Connection) -> Result<Vec<(String, Vec<f32>)>, String> {
    let mut stmt = conn
        .prepare("SELECT note_id, vector FROM embeddings")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let note_id: String = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            Ok((note_id, blob))
        })
        .map_err(|e| e.to_string())?;

    let mut entries = Vec::new();
    for row in rows {
        let (note_id, blob) = row.map_err(|e| e.to_string())?;
        entries.push((note_id, blob_to_vector(&blob)?));
    }
    Ok(entries)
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
    Ok(())
}

/// Loads every block embedding as (note_id, block_id, text, vector).
pub fn load_all_block_embeddings(
    conn: &Connection,
) -> Result<Vec<(String, String, String, Vec<f32>)>, String> {
    let mut stmt = conn
        .prepare("SELECT note_id, block_id, text, vector FROM block_embeddings")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let note_id: String = row.get(0)?;
            let block_id: String = row.get(1)?;
            let text: String = row.get(2)?;
            let blob: Vec<u8> = row.get(3)?;
            Ok((note_id, block_id, text, blob))
        })
        .map_err(|e| e.to_string())?;

    let mut entries = Vec::new();
    for row in rows {
        let (note_id, block_id, text, blob) = row.map_err(|e| e.to_string())?;
        entries.push((note_id, block_id, text, blob_to_vector(&blob)?));
    }
    Ok(entries)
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

/// Applies a topic-tag rename across every vault note, atomically rewriting
/// files (rolling back earlier writes if a later write fails) and re-syncing
/// SQLite knowledge + tag rows. Returns the updated note paths.
pub fn rename_topic_tag_in_vault(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    old_tag: &str,
    new_tag: &str,
) -> Result<Vec<String>, String> {
    let old_key =
        tag_key(old_tag).ok_or_else(|| "INVALID_INPUT: oldTag must not be empty".to_string())?;
    let new_clean =
        normalize_tag(new_tag).ok_or_else(|| "INVALID_INPUT: newTag must not be empty".to_string())?;
    let mut paths: Vec<String> = Vec::new();
    {
        let mut seen = HashSet::new();
        let mut push_path = |path: String, paths: &mut Vec<String>| {
            if crate::path_util::relative_to(root, Path::new(&path)).is_none() {
                return;
            }
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        };
        {
            let mut stmt = conn
                .prepare("SELECT path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([vault_id], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push_path(row.map_err(|e| e.to_string())?, &mut paths);
            }
        }
        {
            let mut stmt = conn
                .prepare("SELECT path FROM notes WHERE path!='' AND id=path")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push_path(row.map_err(|e| e.to_string())?, &mut paths);
            }
        }
    }
    paths.sort();
    let mut planned: Vec<(String, String, String)> = Vec::new();
    for path in paths {
        let Ok(old_content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(new_content) = rewrite_note_tags(&old_content, &old_key, &new_clean) {
            if new_content != old_content {
                planned.push((path, old_content, new_content));
            }
        }
    }
    if planned.is_empty() {
        return Ok(Vec::new());
    }
    let mut written: Vec<(String, String)> = Vec::new();
    for (path, old_content, new_content) in &planned {
        if let Err(error) = write_atomic_note(Path::new(path), new_content) {
            for (previous_path, previous_content) in written.iter().rev() {
                let _ = std::fs::write(previous_path, previous_content);
            }
            return Err(format!("PERSISTENCE: could not update {path}: {error}"));
        }
        written.push((path.clone(), old_content.clone()));
    }
    let mut updated = Vec::with_capacity(planned.len());
    for (path, _old, new_content) in &planned {
        crate::knowledge::sync(conn, vault_id, path, new_content)?;
        let title = Path::new(path)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let aliases = crate::note_properties::list(new_content, "aliases");
        let _ = upsert_note(conn, path, &title, path, &aliases);
        sync_note_tags(conn, path, new_content)?;
        updated.push(path.clone());
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

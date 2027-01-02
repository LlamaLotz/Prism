//! Additive runtime schema. Legacy tables remain readable by existing clients.
use crate::scale_events::IndexMaintenanceProgress;
use rusqlite::{params, Connection};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
static MIGRATION: Mutex<()> = Mutex::new(());

pub fn migrate(conn: &Connection) -> Result<(), String> {
    let _guard = MIGRATION.lock().map_err(|_| "Migration lock unavailable")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > 5 {
        return Err("This database was created by a newer Prism version".into());
    }
    if version == 5 {
        // Additive scale migration is idempotent and runs on already-v5
        // databases once so older v5 files gain the stat/tree columns.
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        ensure_knowledge_columns(&tx)?;
        tx.execute_batch(SCALE_SCHEMA)
            .map_err(crate::db::format_ddl_error)?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(());
    }
    // SQLite backup includes committed WAL pages; copying just the main file does not.
    if let Some(path) = conn.path().filter(|p| !p.is_empty() && *p != ":memory:") {
        let backup = format!("{path}.before-runtime-{}.db", uuid::Uuid::new_v4());
        conn.backup(rusqlite::DatabaseName::Main, &backup, None)
            .map_err(|e| format!("Cannot back up index: {e}"))?;
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if version == 0 {
        tx.execute_batch(SCHEMA)
            .map_err(crate::db::format_ddl_error)?;
    }
    if version < 2 {
        tx.execute_batch(JOURNAL)
            .map_err(crate::db::format_ddl_error)?;
    }
    if version < 3 {
        tx.execute_batch(DOCUMENTS)
            .map_err(crate::db::format_ddl_error)?;
    }
    if version < 5 {
        tx.execute_batch(META_FTS)
            .map_err(crate::db::format_ddl_error)?;
        super::backfill_meta_fts(&tx)?;
    }
    ensure_knowledge_columns(&tx)?;
    tx.execute_batch(SCALE_SCHEMA)
        .map_err(crate::db::format_ddl_error)?;
    tx.execute_batch("PRAGMA user_version = 5")
        .map_err(crate::db::format_ddl_error)?;
    tx.commit().map_err(|e| e.to_string())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, definition: &str) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            rusqlite::params![table, column],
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

fn ensure_knowledge_columns(conn: &Connection) -> Result<(), String> {
    ensure_column(conn, "knowledge_notes", "mtime_ns", "INTEGER")?;
    ensure_column(conn, "knowledge_notes", "size_bytes", "INTEGER")?;
    ensure_column(conn, "knowledge_notes", "parent_rel", "TEXT")?;
    ensure_column(conn, "knowledge_vaults", "tags_reconciled_v1", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}

/// Indexes on pre-existing tables that are safe to create immediately only for
/// small vaults. Large vaults get them from a background maintenance task.
pub(crate) const DEFERRED_INDEXES: &[(&str, &str)] = &[
    (
        "idx_knowledge_notes_vault_hash",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_hash ON knowledge_notes(vault_id, hash)",
    ),
    (
        "idx_knowledge_edges_target",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_edges_target ON knowledge_edges(target_ref COLLATE NOCASE)",
    ),
    (
        "idx_knowledge_chunk_blocks_block",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_chunk_blocks_block ON knowledge_chunk_blocks(block_id)",
    ),
    (
        "idx_links_target",
        "CREATE INDEX IF NOT EXISTS idx_links_target ON links(target)",
    ),
    (
        "idx_tags_name_nocase",
        "CREATE INDEX IF NOT EXISTS idx_tags_name_nocase ON tags(tag_name COLLATE NOCASE, note_id)",
    ),
];

/// Tells a search which matches are metadata rows without reading each row. Not
/// one of `DEFERRED_INDEXES`: its table is newer than the databases those are
/// built on, so it is made only once the table is there.
const SEARCH_ROW_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS idx_knowledge_note_meta_row ON knowledge_note_meta(fts_rowid)";

fn search_row_index_missing(conn: &Connection) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_note_meta')
            AND NOT EXISTS(SELECT 1 FROM sqlite_master
                           WHERE type='index' AND name='idx_knowledge_note_meta_row')",
        [],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// `SEARCH_ROW_INDEX` for a large vault, waiting its turn as the others do.
/// Searches work without it, so a failure is only tried again next time.
fn build_search_row_index(conn: &Connection) {
    let built = search_row_index_missing(conn).and_then(|missing| {
        if missing {
            build_index(conn, SEARCH_ROW_INDEX)?;
        }
        Ok(())
    });
    if let Err(error) = built {
        log::warn!("search row index: {error}");
    }
}

/// Indexes a move needs, as (name, table, statement): the links to a name in
/// any letter case, and what an import wrote at a path. Built with the deferred
/// ones, but not counted among them.
const MOVE_INDEXES: &[(&str, &str, &str)] = &[
    (
        "idx_links_target_nocase",
        "links",
        "CREATE INDEX IF NOT EXISTS idx_links_target_nocase ON links(target COLLATE NOCASE)",
    ),
    (
        "idx_document_outputs_path",
        "document_outputs",
        "CREATE INDEX IF NOT EXISTS idx_document_outputs_path ON document_outputs(path)",
    ),
];

/// The statements of the `MOVE_INDEXES` that have a table and no index yet.
fn missing_move_indexes(conn: &Connection) -> Result<Vec<&'static str>, String> {
    let has = |kind: &str, name: &str| -> Result<bool, String> {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type=?1 AND name=?2)",
            params![kind, name],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
    };
    let mut missing = Vec::new();
    for (index, table, sql) in MOVE_INDEXES {
        if has("table", table)? && !has("index", index)? {
            missing.push(*sql);
        }
    }
    Ok(missing)
}

/// `MOVE_INDEXES` for a large vault, waiting their turn as the others do.
/// Moves are only slower without them, so a failure is tried again next time.
fn build_move_indexes(conn: &Connection) {
    let built = missing_move_indexes(conn)
        .and_then(|missing| missing.iter().try_for_each(|sql| build_index(conn, sql)));
    if let Err(error) = built {
        log::warn!("indexes for moving notes: {error}");
    }
}

/// Creates `DEFERRED_INDEXES` right away when `knowledge_notes` holds at most
/// 20,000 rows. Larger databases defer index creation to a background builder.
pub(crate) fn create_deferred_indexes_if_small(conn: &Connection) -> Result<(), String> {
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if rows > 20_000 {
        return Ok(());
    }
    for (_, sql) in DEFERRED_INDEXES {
        conn.execute_batch(sql).map_err(|e| e.to_string())?;
    }
    create_auxiliary_indexes(conn)?;
    Ok(())
}

/// Supporting indexes on legacy tables that are safe to create when the table
/// exists (used by the small-DB fast path and by background maintenance).
fn create_auxiliary_indexes(conn: &Connection) -> Result<(), String> {
    let has_notes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if has_notes {
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_notes_path ON notes(path)")
            .map_err(|e| e.to_string())?;
    }
    for sql in missing_move_indexes(conn)? {
        conn.execute_batch(sql).map_err(|e| e.to_string())?;
    }
    if search_row_index_missing(conn)? {
        conn.execute_batch(SEARCH_ROW_INDEX)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

const DEFERRED_INDEX_TASK: &str = "deferred_indexes";

/// Disk space available for a database file and the current database size.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DiskSpace {
    pub available: Option<u64>,
    pub db_bytes: Option<u64>,
}

pub(crate) fn disk_space_for(db_path: &Path) -> DiskSpace {
    let db_bytes = std::fs::metadata(db_path).ok().map(|meta| meta.len());
    let probe = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(db_path);
    let available = fs2::available_space(probe).ok();
    DiskSpace { available, db_bytes }
}

/// The indexes are a small part of the database: ask for a quarter of its size,
/// and never less than 512 MB.
fn has_room_for_indexes(available: u64, db_bytes: u64) -> bool {
    available >= (db_bytes / 4).max(512 * 1024 * 1024)
}

fn existing_deferred_indexes(conn: &Connection) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='index' AND name IN (
               'idx_knowledge_notes_vault_hash',
               'idx_knowledge_edges_target',
               'idx_knowledge_chunk_blocks_block',
               'idx_links_target',
               'idx_tags_name_nocase'
             )",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<HashSet<_>, _>>()
        .map_err(|e| e.to_string())
}

fn write_deferred_state(
    conn: &Connection,
    vault_id: &str,
    state: &str,
    cursor: Option<&str>,
) -> Result<(), String> {
    conn.prepare_cached(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES (?1,?2,?3,?4,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           state=excluded.state, cursor=excluded.cursor, updated_at=excluded.updated_at",
    )
    .map_err(|e| e.to_string())?
    .execute(params![vault_id, DEFERRED_INDEX_TASK, state, cursor])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Builds the deferred indexes one at a time, resuming from `maintenance_state`
/// and reporting progress through `emit`. Never creates more than one index at
/// a time so a crash leaves a clean resume point in `maintenance_state`.
pub(crate) fn run_deferred_index_build(
    conn: &Connection,
    vault_id: &str,
    disk: DiskSpace,
    mut emit: impl FnMut(IndexMaintenanceProgress),
) -> Result<(), String> {
    let existing = existing_deferred_indexes(conn)?;
    let missing: Vec<&str> = DEFERRED_INDEXES
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !existing.contains(*name))
        .collect();
    if missing.is_empty() {
        build_search_row_index(conn);
        build_move_indexes(conn);
        let _ = create_auxiliary_indexes(conn);
        let _ = write_deferred_state(conn, vault_id, "done", None);
        return Ok(());
    }
    let total = DEFERRED_INDEXES.len() as u64;
    let mut done = existing.len() as u64;
    if let (Some(available), Some(db_bytes)) = (disk.available, disk.db_bytes) {
        if !has_room_for_indexes(available, db_bytes) {
            let message = format!(
                "Skipped deferred index build: {} bytes free; need 512 MB and a quarter of the database size ({} bytes).",
                available, db_bytes
            );
            let _ = write_deferred_state(conn, vault_id, "skipped", missing.first().copied());
            emit(IndexMaintenanceProgress {
                stage: DEFERRED_INDEX_TASK.into(),
                done,
                total,
                state: "failed".into(),
                message: Some(message),
            });
            return Ok(());
        }
    }

    let stored_cursor: Option<String> = conn
        .query_row(
            "SELECT cursor FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![vault_id, DEFERRED_INDEX_TASK],
            |row| row.get(0),
        )
        .ok()
        .flatten();
    let mut todo: Vec<&str> = missing.clone();
    if let Some(cursor) = stored_cursor.as_deref() {
        if let Some(position) = todo.iter().position(|name| *name == cursor) {
            let mut rotated = todo.split_off(position);
            rotated.extend(todo);
            todo = rotated;
        }
    }
    let first = todo.first().copied();
    write_deferred_state(conn, vault_id, "running", first)?;
    emit(IndexMaintenanceProgress {
        stage: DEFERRED_INDEX_TASK.into(),
        done,
        total,
        state: "running".into(),
        message: None,
    });

    for (index, name) in todo.iter().enumerate() {
        let sql = DEFERRED_INDEXES
            .iter()
            .find_map(|(candidate, sql)| (*candidate == *name).then_some(*sql))
            .ok_or_else(|| format!("Unknown deferred index {name}"))?;
        write_deferred_state(conn, vault_id, "running", Some(name))?;
        if let Err(message) = build_index(conn, sql) {
            let _ = write_deferred_state(conn, vault_id, "failed", Some(name));
            emit(IndexMaintenanceProgress {
                stage: DEFERRED_INDEX_TASK.into(),
                done,
                total,
                state: "failed".into(),
                message: Some(message.clone()),
            });
            return Err(message);
        }
        done += 1;
        if done < total {
            let next = todo.get(index + 1).copied();
            write_deferred_state(conn, vault_id, "running", next)?;
            emit(IndexMaintenanceProgress {
                stage: DEFERRED_INDEX_TASK.into(),
                done,
                total,
                state: "running".into(),
                message: None,
            });
        }
    }
    if done >= total {
        build_search_row_index(conn);
        build_move_indexes(conn);
        let _ = create_auxiliary_indexes(conn);
        write_deferred_state(conn, vault_id, "done", None)?;
        emit(IndexMaintenanceProgress {
            stage: DEFERRED_INDEX_TASK.into(),
            done,
            total,
            state: "done".into(),
            message: None,
        });
    }
    Ok(())
}

const EDGE_TARGETS_TASK: &str = "edge_targets";
pub(crate) const EDGE_TARGETS_BATCH: i64 = 2000;

fn write_task_state(
    conn: &Connection,
    vault_id: &str,
    task: &str,
    state: &str,
    cursor: Option<&str>,
) -> Result<(), String> {
    conn.prepare_cached(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES (?1,?2,?3,?4,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           state=excluded.state, cursor=excluded.cursor, updated_at=excluded.updated_at",
    )
    .map_err(|e| e.to_string())?
    .execute(params![vault_id, task, state, cursor])
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// A vault without notes has no edges yet, and `sync` writes the link key of
/// every edge it adds, so there is nothing for `run_edge_targets` to fill. An
/// older Prism that writes later resets the task, as always.
pub(crate) fn mark_new_vault_edge_targets(conn: &Connection, vault_id: &str) -> Result<(), String> {
    let has_notes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM knowledge_notes WHERE vault_id=?1)",
            [vault_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if has_notes {
        return Ok(());
    }
    write_task_state(conn, vault_id, EDGE_TARGETS_TASK, "done", None)
}

const EDGE_FILL_SQL: &str = "SELECT rowid,source,source_block,target_ref FROM knowledge_edges
     WHERE rowid>?1 ORDER BY rowid LIMIT ?2";
const EDGE_CLEAN_SQL: &str = "SELECT rowid, NOT EXISTS(SELECT 1 FROM knowledge_edges e
       WHERE e.source_block=t.source_block AND e.target_ref=t.target_ref)
     FROM knowledge_edge_targets t WHERE t.rowid>?1 ORDER BY t.rowid LIMIT ?2";

/// One batch of the `edge_targets` task. Returns the next `(phase, rowid)`, or
/// `None` once both phases are exhausted.
fn edge_targets_batch(
    conn: &Connection,
    phase: &str,
    after: i64,
    batch: i64,
) -> Result<Option<(&'static str, i64)>, String> {
    let error = |e: rusqlite::Error| e.to_string();
    if phase == "fill" {
        let rows: Vec<(i64, String, String, String)> = {
            let mut stmt = conn.prepare_cached(EDGE_FILL_SQL).map_err(error)?;
            let rows = stmt
                .query_map(params![after, batch], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(error)?;
            rows.collect::<Result<_, _>>().map_err(error)?
        };
        let Some(last) = rows.last().map(|row| row.0) else {
            return Ok(Some(("clean", 0)));
        };
        let mut insert = conn
            .prepare_cached(
                "INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key)
                 VALUES (?1,?2,?3,?4)
                 ON CONFLICT(source_block,target_ref) DO UPDATE SET
                   source=excluded.source,target_key=excluded.target_key
                 WHERE source!=excluded.source OR target_key!=excluded.target_key",
            )
            .map_err(error)?;
        for (_, source, block, target) in &rows {
            insert
                .execute(params![block, target, source, super::link_target_key(target)])
                .map_err(error)?;
        }
        return Ok(Some(("fill", last)));
    }
    let rows: Vec<(i64, bool)> = {
        let mut stmt = conn.prepare_cached(EDGE_CLEAN_SQL).map_err(error)?;
        let rows = stmt
            .query_map(params![after, batch], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    let Some(last) = rows.last().map(|row| row.0) else {
        return Ok(None);
    };
    let mut delete = conn
        .prepare_cached("DELETE FROM knowledge_edge_targets WHERE rowid=?1")
        .map_err(error)?;
    for (rowid, orphan) in rows {
        if orphan {
            delete.execute([rowid]).map_err(error)?;
        }
    }
    Ok(Some(("clean", last)))
}

/// Fills `knowledge_edge_targets` from `knowledge_edges` and drops rows whose
/// edge is gone, one short transaction per batch. Resumes from
/// `maintenance_state`; restarts when an older Prism wrote to the vault.
/// Stops, leaving the cursor, as soon as `keep_going` returns false.
pub(crate) fn run_edge_targets(
    conn: &Connection,
    vault_id: &str,
    batch: i64,
    mut keep_going: impl FnMut() -> bool,
    mut emit: impl FnMut(IndexMaintenanceProgress),
) -> Result<(), String> {
    if vault_id.is_empty() {
        return Ok(());
    }
    super::note_foreign_writes(conn, vault_id, true)?;
    if super::edge_targets_ready(conn, vault_id) {
        return Ok(());
    }
    let total: i64 = conn
        .query_row("SELECT COALESCE(MAX(rowid),0) FROM knowledge_edges", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let mut progress = |done: i64, state: &str| {
        emit(IndexMaintenanceProgress {
            stage: EDGE_TARGETS_TASK.into(),
            done: done.clamp(0, total) as u64,
            total: total as u64,
            state: state.into(),
            message: None,
        })
    };
    progress(0, "running");
    let mut batches = 0usize;
    // Rows per transaction, adjusted so one takes about 30 ms.
    let mut rows = batch.min(200);
    loop {
        if !keep_going() {
            return Ok(());
        }
        let tx = crate::db::begin_immediate(conn)?;
        let started = std::time::Instant::now();
        // Read inside the transaction: a foreign write may have reset the task.
        let cursor: Option<String> = tx
            .query_row(
                "SELECT cursor FROM maintenance_state WHERE vault_id=?1 AND task=?2",
                params![vault_id, EDGE_TARGETS_TASK],
                |r| r.get(0),
            )
            .unwrap_or(None);
        let (phase, after) = cursor
            .as_deref()
            .and_then(|c| c.split_once(':'))
            .and_then(|(phase, rowid)| Some((phase.to_string(), rowid.parse::<i64>().ok()?)))
            .unwrap_or_else(|| ("fill".into(), 0));
        let next = edge_targets_batch(&tx, &phase, after, rows)?;
        if let Some((phase, rowid)) = next {
            write_task_state(
                &tx,
                vault_id,
                EDGE_TARGETS_TASK,
                "running",
                Some(&format!("{phase}:{rowid}")),
            )?;
            tx.commit().map_err(|e| e.to_string())?;
            let took = started.elapsed().as_millis().max(1) as i64;
            rows = (rows.saturating_mul(30) / took).min(rows.saturating_mul(2)).clamp(1, batch.max(1));
            batches += 1;
            if phase == "fill" && batches % 25 == 0 {
                progress(rowid, "running");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        if super::note_foreign_writes(&tx, vault_id, false)? {
            tx.commit().map_err(|e| e.to_string())?;
            continue;
        }
        write_task_state(&tx, vault_id, EDGE_TARGETS_TASK, "done", None)?;
        tx.execute(
            "UPDATE maintenance_state SET state='done',updated_at=unixepoch()
             WHERE vault_id=?1 AND task='derived_revision'",
            [vault_id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        progress(total, "done");
        return Ok(());
    }
}

/// Pause between indexes so writers waiting on the build get the lock.
const INDEX_PAUSE: std::time::Duration = std::time::Duration::from_millis(300);

/// Creates one index. It starts only when no save or index batch holds the
/// operations lock and no initial index run is active; the lock is released as
/// soon as SQLite's write lock is taken.
fn build_index(conn: &Connection, sql: &str) -> Result<(), String> {
    let error = |e: rusqlite::Error| e.to_string();
    loop {
        let indexing: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM knowledge_jobs
                     WHERE kind='INDEX' AND state IN ('queued','running'))",
                [],
                |r| r.get(0),
            )
            .map_err(error)?;
        if !indexing {
            if let Some(guard) = super::operations::try_lock()? {
                // With the lock, only a short wait for the database: it is
                // tried again below.
                conn.busy_timeout(super::operations::BACKGROUND_WAIT)
                    .map_err(error)?;
                let begun = rusqlite::Transaction::new_unchecked(
                    conn,
                    rusqlite::TransactionBehavior::Immediate,
                );
                let tx = match begun {
                    Ok(tx) => tx,
                    Err(busy) if crate::db::is_busy(&busy.to_string()) => {
                        drop(guard);
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                    Err(other) => return Err(error(other)),
                };
                conn.busy_timeout(std::time::Duration::from_secs(120))
                    .map_err(error)?;
                let building = crate::db::IndexBuildGuard::new();
                drop(guard);
                tx.execute_batch(sql).map_err(error)?;
                tx.commit().map_err(error)?;
                drop(building);
                std::thread::sleep(INDEX_PAUSE);
                return Ok(());
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Accepts either an owned `AppHandle` or a reference so background starters
/// can be called from sync and command paths alike.
pub(crate) trait IntoAppHandle {
    fn into_app_handle(self) -> tauri::AppHandle;
}

impl IntoAppHandle for tauri::AppHandle {
    fn into_app_handle(self) -> tauri::AppHandle {
        self
    }
}

impl IntoAppHandle for &tauri::AppHandle {
    fn into_app_handle(self) -> tauri::AppHandle {
        self.clone()
    }
}

fn running_maintenance() -> &'static Mutex<HashSet<PathBuf>> {
    static RUNNING: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    RUNNING.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Starts the background deferred-index builder and bounded maintenance pass
/// for the active database. Returns immediately; only one worker runs per file.
pub(crate) fn start_index_maintenance<A: IntoAppHandle>(app: A) {
    let app = app.into_app_handle();
    let Ok(path) = crate::db::db_path(&app) else {
        return;
    };
    let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    {
        let mut running = running_maintenance()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !running.insert(key.clone()) {
            return;
        }
    }
    struct Release {
        key: PathBuf,
    }
    impl Drop for Release {
        fn drop(&mut self) {
            if let Ok(mut running) = running_maintenance().lock() {
                running.remove(&self.key);
            }
        }
    }
    let _ = std::thread::Builder::new()
        .name("prism-index-maintenance".into())
        .spawn(move || {
            let _release = Release { key };
            // A start for another vault is refused while this thread runs, so
            // follow the active vault until it stops changing.
            loop {
                let vault_id = crate::knowledge::current(&app)
                    .map(|scope| scope.vault_id)
                    .unwrap_or_default();
                // Each step records what it has done.
                let wanted = || {
                    crate::knowledge::current(&app)
                        .map(|scope| scope.vault_id)
                        .unwrap_or_default()
                        == vault_id
                };
                if let Err(error) =
                    crate::db::retry_busy(&wanted, || run_maintenance(&app, &path, &vault_id))
                {
                    log::warn!("index maintenance: {error}");
                }
                let changed = crate::knowledge::current(&app)
                    .is_ok_and(|scope| scope.vault_id != vault_id);
                if !changed {
                    break;
                }
            }
            crate::resolver::resume_edge_maintenance(&app);
        });
}

/// One maintenance pass. Vault-scoped steps stop when the active vault changes.
fn run_maintenance(app: &tauri::AppHandle, path: &Path, vault_id: &str) -> Result<(), String> {
    use tauri::Emitter;
    let conn = crate::db::init_db(app)?;
    let emit = |progress: IndexMaintenanceProgress| {
        let _ = app.emit(
            crate::scale_events::INDEX_MAINTENANCE_PROGRESS_CHANNEL,
            progress,
        );
    };
    let disk = if path.as_os_str().is_empty() || path == Path::new(":memory:") {
        DiskSpace::default()
    } else {
        disk_space_for(path)
    };
    if let Err(error) = run_deferred_index_build(&conn, vault_id, disk, emit) {
        if crate::db::is_busy(&error) {
            return Err(error);
        }
        log::warn!("deferred index build: {error}");
    }
    let active = || crate::db::vault_is_active(app, vault_id);
    run_edge_targets(&conn, vault_id, EDGE_TARGETS_BATCH, active, emit)?;
    // Short pauses keep pruning from crowding out saves.
    let paced = || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        crate::db::vault_is_active(app, vault_id)
    };
    crate::knowledge::jobs::prune_finished_jobs_while(&conn, vault_id, 500, paced)?;
    while paced() && crate::db::prune_old_events(&conn, vault_id, 500, 1)? > 0 {}
    // Once a day per vault: the walk visits every note.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    crate::db::prune_deleted_blocks_due(&conn, vault_id, now, 500, paced)?;
    crate::db::resume_topic_renames_best_effort(app.clone());
    Ok(())
}

/// Additive scale tables/columns/indexes (idempotent).
const SCALE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS vault_folders (
 vault_root TEXT NOT NULL, rel_path TEXT NOT NULL, parent_rel TEXT NOT NULL, name TEXT NOT NULL,
 direct_folder_count INTEGER NOT NULL DEFAULT 0, direct_note_count INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(vault_root, rel_path));
CREATE INDEX IF NOT EXISTS idx_vault_folders_parent ON vault_folders(vault_root, parent_rel, name COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS vault_relocations (
 id TEXT PRIMARY KEY, vault_root TEXT NOT NULL, kind TEXT NOT NULL, old_rel TEXT NOT NULL,
 new_rel TEXT NOT NULL, state TEXT NOT NULL, fs_done INTEGER NOT NULL DEFAULT 0,
 total_items INTEGER NOT NULL DEFAULT 1, moved_items INTEGER NOT NULL DEFAULT 0, error TEXT,
 created_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX IF NOT EXISTS idx_vault_relocations_vault ON vault_relocations(vault_root, state);
CREATE TABLE IF NOT EXISTS resolved_graph_edges (
 source TEXT NOT NULL, target TEXT NOT NULL, PRIMARY KEY(source, target));
CREATE INDEX IF NOT EXISTS idx_resolved_graph_edges_target ON resolved_graph_edges(target);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_parent_rel ON knowledge_notes(vault_id, deleted, parent_rel, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_title_nocase ON knowledge_notes(title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_title_nocase ON knowledge_notes(vault_id, deleted, title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_knowledge_notes_path_nocase ON knowledge_notes(vault_id, deleted, path COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS knowledge_edge_targets (
 source_block TEXT NOT NULL, target_ref TEXT NOT NULL, source TEXT NOT NULL, target_key TEXT NOT NULL,
 PRIMARY KEY(source_block, target_ref));
CREATE INDEX IF NOT EXISTS idx_knowledge_edge_targets_key ON knowledge_edge_targets(target_key, source);
CREATE TABLE IF NOT EXISTS graph_node_degree (
 vault_id TEXT NOT NULL, note_id TEXT NOT NULL, degree INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(vault_id, note_id));
CREATE INDEX IF NOT EXISTS idx_graph_node_degree_vault ON graph_node_degree(vault_id, degree DESC);
CREATE TABLE IF NOT EXISTS block_vectors_i8 (
 note_id TEXT NOT NULL, block_id TEXT NOT NULL, scale REAL NOT NULL, vector BLOB NOT NULL,
 PRIMARY KEY(note_id, block_id));
CREATE TABLE IF NOT EXISTS maintenance_state (
 vault_id TEXT NOT NULL, task TEXT NOT NULL, state TEXT NOT NULL, cursor TEXT,
 updated_at INTEGER NOT NULL, PRIMARY KEY(vault_id, task));
CREATE TABLE IF NOT EXISTS topic_rename_journal (
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, old_key TEXT NOT NULL, new_tag TEXT NOT NULL,
 cursor TEXT, state TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS neural_projection_meta (
 vault_id TEXT PRIMARY KEY,
 model_signature TEXT NOT NULL,
 proj_version INTEGER NOT NULL,
 matryoshka_dim INTEGER NOT NULL,
 layout_kind TEXT NOT NULL,
 embedded_note_count INTEGER NOT NULL,
 embedded_block_count INTEGER NOT NULL,
 state_fingerprint TEXT NOT NULL,
 computed_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS neural_note_coords (
 vault_id TEXT NOT NULL,
 note_uid TEXT NOT NULL,
 x REAL NOT NULL,
 y REAL NOT NULL,
 z REAL NOT NULL,
 source_hash TEXT NOT NULL,
 PRIMARY KEY (vault_id, note_uid));
CREATE TABLE IF NOT EXISTS neural_block_coords (
 vault_id TEXT NOT NULL,
 block_uid TEXT NOT NULL,
 note_uid TEXT NOT NULL,
 dx REAL NOT NULL,
 dy REAL NOT NULL,
 dz REAL NOT NULL,
 PRIMARY KEY (vault_id, block_uid));
CREATE INDEX IF NOT EXISTS idx_neural_block_coords_note
 ON neural_block_coords (vault_id, note_uid);
"#;

/// Tracks the synthetic `__meta__` FTS row per note so alias/tag/folder/anchor
/// changes can replace it without scanning the whole FTS index.
const META_FTS: &str = r#"
CREATE TABLE IF NOT EXISTS knowledge_note_meta(note_id TEXT PRIMARY KEY, fts_rowid INTEGER NOT NULL);
"#;

const DOCUMENTS: &str = r#"
CREATE TABLE knowledge_documents(id TEXT NOT NULL, vault_id TEXT NOT NULL, locator TEXT NOT NULL, PRIMARY KEY(vault_id,id));
CREATE TABLE document_revisions(revision TEXT NOT NULL, vault_id TEXT NOT NULL, document_id TEXT NOT NULL, source_hash TEXT NOT NULL, settings TEXT NOT NULL, runtime TEXT NOT NULL, artifact TEXT NOT NULL, artifact_hash TEXT NOT NULL, bytes INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, last_used INTEGER NOT NULL DEFAULT(unixepoch()), PRIMARY KEY(vault_id,revision));
CREATE TABLE document_imports(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,job_id TEXT,state TEXT NOT NULL,payload TEXT NOT NULL,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE INDEX document_imports_vault ON document_imports(vault_id,state);
CREATE TABLE document_outputs(vault_id TEXT NOT NULL,document_id TEXT NOT NULL,output_key TEXT NOT NULL,note_id TEXT NOT NULL,path TEXT NOT NULL,revision TEXT NOT NULL,fingerprint TEXT NOT NULL,physical_id TEXT NOT NULL,PRIMARY KEY(vault_id,document_id,output_key));
CREATE TABLE document_block_sources(block_id TEXT PRIMARY KEY,document_id TEXT NOT NULL,revision TEXT NOT NULL,document_block_id TEXT NOT NULL,content_hash TEXT NOT NULL,location TEXT);
CREATE TABLE document_import_batches(id TEXT PRIMARY KEY,vault_id TEXT NOT NULL,state TEXT NOT NULL,payload TEXT NOT NULL,error TEXT,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
"#;

const JOURNAL: &str = "CREATE TABLE knowledge_operations(id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, tool TEXT NOT NULL, state TEXT NOT NULL, payload TEXT NOT NULL, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch())); CREATE INDEX knowledge_operations_vault ON knowledge_operations(vault_id,created_at);";

const SCHEMA: &str = r#"
CREATE TABLE knowledge_vaults(id TEXT PRIMARY KEY, root TEXT NOT NULL UNIQUE, revision INTEGER NOT NULL DEFAULT 0, tags_reconciled_v1 INTEGER NOT NULL DEFAULT 0);
CREATE TABLE knowledge_notes(
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL REFERENCES knowledge_vaults(id),
 path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, hash TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
 deleted INTEGER NOT NULL DEFAULT 0, empty_fts_rowid INTEGER, updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
 mtime_ns INTEGER, size_bytes INTEGER, parent_rel TEXT);
CREATE INDEX knowledge_notes_vault ON knowledge_notes(vault_id, deleted, path);
CREATE TABLE knowledge_blocks(
 id TEXT PRIMARY KEY, note_id TEXT NOT NULL REFERENCES knowledge_notes(id), anchor TEXT,
 text TEXT NOT NULL, kind TEXT NOT NULL, heading_path TEXT NOT NULL, hash TEXT NOT NULL,
 ordinal INTEGER NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
 source_id TEXT, source_page INTEGER, source_bbox TEXT, fts_rowid INTEGER, deleted INTEGER NOT NULL DEFAULT 0,
 updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX knowledge_blocks_note ON knowledge_blocks(note_id, deleted, ordinal);
CREATE VIRTUAL TABLE knowledge_fts USING fts5(block_id UNINDEXED, note_id UNINDEXED, title, text, tokenize='unicode61');
CREATE TABLE knowledge_edges(source TEXT NOT NULL, source_block TEXT NOT NULL, target_ref TEXT NOT NULL, target_anchor TEXT, start_line INTEGER NOT NULL, PRIMARY KEY(source_block,target_ref,target_anchor));
CREATE INDEX knowledge_edges_source ON knowledge_edges(source);
CREATE TABLE knowledge_embedding_provenance(path TEXT NOT NULL, kind TEXT NOT NULL, hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(path,kind));
CREATE TABLE knowledge_chunk_blocks(
 note_id TEXT NOT NULL, chunk_id TEXT NOT NULL, block_id TEXT NOT NULL REFERENCES knowledge_blocks(id),
 input_hash TEXT NOT NULL, model TEXT NOT NULL, PRIMARY KEY(note_id,chunk_id,block_id));
CREATE TABLE knowledge_jobs(
 id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL,
 priority INTEGER NOT NULL, state TEXT NOT NULL, progress REAL NOT NULL DEFAULT 0,
 payload TEXT NOT NULL, dependencies TEXT NOT NULL DEFAULT '[]',
 cpu_budget INTEGER NOT NULL DEFAULT 1, gpu_budget INTEGER NOT NULL DEFAULT 0,
 memory_estimate INTEGER NOT NULL DEFAULT 0, error TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch()),
 updated_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE UNIQUE INDEX knowledge_jobs_active ON knowledge_jobs(vault_id,dedup) WHERE state IN ('queued','running','waiting_for_approval');
CREATE TABLE knowledge_events(sequence INTEGER PRIMARY KEY AUTOINCREMENT, vault_id TEXT NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE INDEX knowledge_events_vault ON knowledge_events(vault_id,sequence);
"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_is_additive_and_repeatable() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE history(value TEXT); INSERT INTO history VALUES ('keep')")
            .unwrap();
        migrate(&c).unwrap();
        migrate(&c).unwrap();
        assert_eq!(
            c.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "keep"
        );
        assert!(c
            .execute(
                "INSERT INTO knowledge_fts VALUES ('b','n','Title','unopened content')",
                []
            )
            .is_ok());
    }
    #[test]
    fn v5_upgrade_backfills_meta_fts_rows_once() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c.execute_batch(DOCUMENTS).unwrap();
        c.execute_batch(
            "CREATE TABLE aliases(note_id TEXT, alias TEXT);
             CREATE TABLE tags(note_id TEXT, tag_name TEXT);
             INSERT INTO knowledge_vaults(id,root) VALUES ('v','/vault');
             INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES ('n1','v','/vault/Biology/Cell.md','Cell','h');
             INSERT INTO aliases VALUES ('/vault/Biology/Cell.md','Plasma Membrane');
             INSERT INTO tags VALUES ('/vault/Biology/Cell.md','@cytology');
             INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,anchor)
               VALUES ('b1','n1','ATP fuel','paragraph','[\"Cell\"]','h',0,1,1,'energy');
             PRAGMA user_version=4;",
        )
        .unwrap();
        migrate(&c).unwrap();
        let (block_id, title, text): (String, String, String) = c
            .query_row(
                "SELECT f.block_id,f.title,f.text FROM knowledge_fts f JOIN knowledge_note_meta m ON m.fts_rowid=f.rowid WHERE m.note_id='n1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(block_id, "__meta__");
        assert_eq!(title, "Cell");
        assert!(text.contains("Plasma Membrane"), "{text}");
        assert!(text.contains("cytology"), "{text}");
        assert!(text.contains("Biology"), "{text}");
        assert!(text.contains("^energy"), "{text}");
        // Re-running the migration (or an upgrade) must not duplicate rows:
        // one rebuilt block FTS row plus one synthetic metadata row.
        migrate(&c).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_fts", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM knowledge_note_meta", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    #[test]
    fn v5_database_gains_scale_tables_and_deferred_indexes_without_losing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing-v5.db");
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(DOCUMENTS).unwrap();
            c.execute_batch(JOURNAL).unwrap();
            c.execute_batch(
                "PRAGMA user_version=5;
                 INSERT INTO knowledge_vaults(id,root) VALUES('v','/vault');
                 INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision,deleted)
                   VALUES('n1','v','/vault/A.md','A','h1',1,0),
                         ('n2','v','/vault/B.md','B','h2',1,0);
                 INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line)
                   VALUES('b1','n1','keep me','paragraph','[]','bh',0,1,1);
                 INSERT INTO knowledge_edges(source,source_block,target_ref,start_line)
                   VALUES('/vault/A.md','b1','B',1);
                 INSERT INTO knowledge_chunk_blocks(note_id,chunk_id,block_id,input_hash,model)
                   VALUES('n1','c1','b1','ih','m');",
            )
            .unwrap();
        }
        {
            let db = crate::db::Database::open(&path).unwrap();
            assert_eq!(
                db.conn
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT text FROM knowledge_blocks WHERE id='b1'", [], |r| r
                        .get::<_, String>(0))
                    .unwrap(),
                "keep me"
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_edges", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_chunk_blocks", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            for table in [
                "knowledge_edge_targets",
                "graph_node_degree",
                "block_vectors_i8",
                "maintenance_state",
                "topic_rename_journal",
            ] {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                        [table],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "missing table {table}");
            }
            for (name, _) in DEFERRED_INDEXES {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                        [name],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "missing deferred index {name}");
            }
            for table in [
                "knowledge_edge_targets",
                "graph_node_degree",
                "block_vectors_i8",
                "maintenance_state",
                "topic_rename_journal",
            ] {
                assert_eq!(
                    db.conn
                        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                            .get::<_, i64>(0))
                        .unwrap(),
                    0,
                    "new table {table} starts empty"
                );
            }
        }
        crate::db::reset_db_init_cache_for_test();
        {
            let db = crate::db::Database::open(&path).unwrap();
            assert_eq!(
                db.conn
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            assert_eq!(
                db.conn
                    .query_row("SELECT count(*) FROM knowledge_notes", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                2
            );
            for (name, _) in DEFERRED_INDEXES {
                let exists: bool = db
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                        [name],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert!(exists, "deferred index {name} disappeared on reopen");
            }
        }
    }

    #[test]
    fn deferred_indexes_are_created_only_up_to_twenty_thousand_rows() {
        fn build(rows: usize) -> Connection {
            let c = Connection::open_in_memory().unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(
                "CREATE TABLE links(source TEXT, target TEXT);
                 CREATE TABLE tags(note_id TEXT, tag_name TEXT);
                 INSERT INTO knowledge_vaults(id,root) VALUES('v','/vault');",
            )
            .unwrap();
            c.execute_batch("BEGIN").unwrap();
            {
                let mut stmt = c
                    .prepare(
                        "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision,deleted)
                         VALUES(?1,'v',?2,?3,?4,1,0)",
                    )
                    .unwrap();
                for index in 0..rows {
                    stmt.execute(rusqlite::params![
                        format!("n{index}"),
                        format!("/vault/{index}.md"),
                        format!("T{index}"),
                        format!("h{index}")
                    ])
                    .unwrap();
                }
            }
            c.execute_batch("COMMIT").unwrap();
            c
        }
        fn created_count(c: &Connection) -> i64 {
            c.query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type='index' AND name IN (
                   'idx_knowledge_notes_vault_hash',
                   'idx_knowledge_edges_target',
                   'idx_knowledge_chunk_blocks_block',
                   'idx_links_target',
                   'idx_tags_name_nocase'
                 )",
                [],
                |r| r.get(0),
            )
            .unwrap()
        }

        let small = build(20_000);
        create_deferred_indexes_if_small(&small).unwrap();
        assert_eq!(created_count(&small), 5);
        // Running again is a no-op.
        create_deferred_indexes_if_small(&small).unwrap();
        assert_eq!(created_count(&small), 5);

        let large = build(20_001);
        create_deferred_indexes_if_small(&large).unwrap();
        assert_eq!(created_count(&large), 0);
    }

    #[test]
    fn deferred_index_builder_skips_on_low_disk_resumes_and_emits_progress() {
        let c = Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c.execute_batch(
            "CREATE TABLE links(source TEXT, target TEXT);
             CREATE TABLE tags(note_id TEXT, tag_name TEXT);
             INSERT INTO knowledge_vaults(id,root) VALUES('v','/vault');",
        )
        .unwrap();
        let tx = c.unchecked_transaction().unwrap();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO knowledge_notes(id,vault_id,path,title,hash)
                     VALUES(?1,'v',?2,?3,?4)",
                )
                .unwrap();
            for index in 0..20_001 {
                stmt.execute(params![
                    format!("n{index}"),
                    format!("/vault/{index}.md"),
                    format!("T{index}"),
                    format!("h{index}")
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();

        let mut events: Vec<IndexMaintenanceProgress> = Vec::new();
        run_deferred_index_build(
            &c,
            "v",
            DiskSpace {
                available: Some(100),
                db_bytes: Some(1_000),
            },
            |progress| events.push(progress),
        )
        .unwrap();
        assert!(existing_deferred_indexes(&c).unwrap().is_empty());
        let state: String = c
            .query_row(
                "SELECT state FROM maintenance_state WHERE vault_id='v' AND task='deferred_indexes'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "skipped");
        let skipped = events.last().unwrap();
        assert_eq!(skipped.state, "failed");
        assert!(skipped
            .message
            .as_deref()
            .unwrap_or("")
            .contains("Skipped"));

        events.clear();
        run_deferred_index_build(
            &c,
            "v",
            DiskSpace {
                available: Some(1 << 30),
                db_bytes: Some(1_000),
            },
            |progress| events.push(progress),
        )
        .unwrap();
        assert_eq!(existing_deferred_indexes(&c).unwrap().len(), DEFERRED_INDEXES.len());
        assert!(events.iter().any(|event| event.state == "running"));
        let last = events.last().unwrap();
        assert_eq!(last.state, "done");
        assert_eq!(last.done, DEFERRED_INDEXES.len() as u64);
        assert_eq!(last.total, DEFERRED_INDEXES.len() as u64);

        // Drop two indexes and simulate a crash mid-build with a stored cursor.
        c.execute_batch(
            "DROP INDEX idx_tags_name_nocase;
             DROP INDEX idx_links_target;
             UPDATE maintenance_state SET state='running', cursor='idx_tags_name_nocase'
             WHERE vault_id='v' AND task='deferred_indexes';",
        )
        .unwrap();
        events.clear();
        run_deferred_index_build(
            &c,
            "v",
            DiskSpace {
                available: Some(1 << 30),
                db_bytes: Some(1_000),
            },
            |progress| events.push(progress),
        )
        .unwrap();
        assert_eq!(existing_deferred_indexes(&c).unwrap().len(), DEFERRED_INDEXES.len());
        assert_eq!(events.first().unwrap().done, 3);
        assert_eq!(events.last().unwrap().state, "done");
        let state: String = c
            .query_row(
                "SELECT state FROM maintenance_state WHERE vault_id='v' AND task='deferred_indexes'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "done");
    }

    #[test]
    fn index_build_needs_half_a_gigabyte_or_a_quarter_of_the_database() {
        const MB: u64 = 1024 * 1024;
        assert!(has_room_for_indexes(512 * MB, 1024 * MB));
        assert!(has_room_for_indexes(1024 * MB, 4096 * MB));
        assert!(!has_room_for_indexes(511 * MB, 100 * MB));
        assert!(!has_room_for_indexes(600 * MB, 4096 * MB));
    }

    #[test]
    fn index_build_does_not_start_while_the_operations_lock_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.db");
        let db = crate::db::Database::open(&path).unwrap();
        db.conn.execute_batch("DROP INDEX idx_links_target").unwrap();
        let held = crate::knowledge::operations::lock().unwrap();
        let builder = std::thread::spawn({
            let path = path.clone();
            move || {
                let c = Connection::open(path).unwrap();
                run_deferred_index_build(&c, "v", DiskSpace::default(), |_| {}).unwrap();
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!existing_deferred_indexes(&db.conn).unwrap().contains("idx_links_target"));
        drop(held);
        builder.join().unwrap();
        assert!(existing_deferred_indexes(&db.conn).unwrap().contains("idx_links_target"));
    }

    #[test]
    fn the_search_row_index_is_added_to_a_database_that_already_has_the_others() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let c = &db.conn;
        assert!(!search_row_index_missing(c).unwrap(), "a new database has it");
        c.execute_batch("DROP INDEX idx_knowledge_note_meta_row").unwrap();
        assert!(search_row_index_missing(c).unwrap());
        run_deferred_index_build(c, "v", DiskSpace::default(), |_| {}).unwrap();
        assert!(!search_row_index_missing(c).unwrap());
    }

    #[test]
    fn edge_target_batches_seek_by_rowid() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let plan = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = db.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let rows = stmt.query_map(values, |r| r.get::<_, String>(3)).unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>().join("\n")
        };
        for sql in [EDGE_FILL_SQL, EDGE_CLEAN_SQL] {
            let detail = plan(sql, &[&0i64, &2000i64]);
            assert!(detail.contains("INTEGER PRIMARY KEY (rowid>?)"), "{detail}");
            assert!(!detail.contains("SCAN e"), "{detail}");
        }
    }

    #[test]
    fn failed_schema_rolls_back() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE knowledge_blocks(id TEXT)")
            .unwrap();
        assert!(migrate(&c).is_err());
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(c.prepare("SELECT * FROM knowledge_vaults").is_err());
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;
    #[test]
    fn upgrade_v1_and_failed_upgrade_preserve_original_database_and_markdown() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            let note = dir.path().join("note.md");
            std::fs::write(&note, "# Original 🦀").unwrap();
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch("PRAGMA user_version=1; CREATE TABLE history(value TEXT); INSERT INTO history VALUES('keep');").unwrap();
            if fail {
                c.execute_batch("CREATE INDEX knowledge_operations_vault ON history(value)")
                    .unwrap();
            }
            assert_eq!(migrate(&c).is_err(), fail);
            assert_eq!(
                c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                if fail { 1 } else { 5 }
            );
            assert_eq!(
                c.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "keep"
            );
            if fail {
                assert!(c.prepare("SELECT * FROM knowledge_operations").is_err());
            } else {
                migrate(&c).unwrap();
            }
            assert_eq!(std::fs::read_to_string(&note).unwrap(), "# Original 🦀");
            let backups: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains("before-runtime"))
                .collect();
            assert_eq!(backups.len(), 1);
            let backup = Connection::open(backups[0].path()).unwrap();
            assert_eq!(
                backup
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                backup
                    .query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "keep"
            );
        }
    }
    #[test]
    fn document_upgrade_v2_backups_and_rolls_back_without_touching_notes() {
        for fail in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch(JOURNAL).unwrap();
            c.execute_batch("PRAGMA user_version=2; CREATE TABLE history(value TEXT); INSERT INTO history VALUES('preserve');").unwrap();
            let note = dir.path().join("Original.md");
            std::fs::write(&note, "Unchanged 日本").unwrap();
            if fail {
                c.execute_batch("CREATE INDEX document_imports_vault ON history(value)")
                    .unwrap();
            }
            assert_eq!(migrate(&c).is_err(), fail);
            assert_eq!(
                c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                if fail { 2 } else { 5 }
            );
            if fail {
                assert!(c.prepare("SELECT * FROM knowledge_documents").is_err());
            } else {
                migrate(&c).unwrap();
            }
            assert_eq!(std::fs::read_to_string(note).unwrap(), "Unchanged 日本");
            let backups = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains("before-runtime"))
                .collect::<Vec<_>>();
            assert_eq!(backups.len(), 1);
            let backup = Connection::open(backups[0].path()).unwrap();
            assert_eq!(
                backup
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                backup
                    .query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "preserve"
            );
        }
    }
    #[test]
    fn backup_contains_committed_wal_and_original_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE history(value TEXT); INSERT INTO history VALUES ('precious history');").unwrap();
        migrate(&c).unwrap();
        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains("before-runtime"))
            .unwrap();
        let b = Connection::open(backup).unwrap();
        assert_eq!(
            b.query_row("SELECT value FROM history", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "precious history"
        );
        assert_eq!(
            b.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

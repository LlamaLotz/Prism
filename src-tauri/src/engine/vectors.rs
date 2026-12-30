//! Vector search over SQLite: signatures nominate candidates, the exact vectors
//! (fetched by rowid) rank them.
//!
//! Three source tables feed the two signature files of a vault: note vectors
//! (`embeddings`), legacy f32 block vectors (`block_embeddings`) and int8 block
//! vectors (`block_vectors_i8`). A note's f32 block rows, when present, win
//! over its int8 rows: this build deletes them when it writes int8, so they can
//! only come from an older Prism that wrote later.
//!
//! Changes are found through indexed `updated_at` / rowid watermarks, so rows
//! written by an older build are picked up without any cooperation from it;
//! deleted rows are dropped when a search next nominates them.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use super::laps::Lap;
use super::signatures::{signature, Format, Mark, Probe, Store, Writer, BLOCK_BITS, NOTE_BITS};

const NOTES: usize = 0;
const BLOCKS_F32: usize = 1;
const BLOCKS_I8: usize = 2;
const TABLES: [&str; 3] = ["embeddings", "block_embeddings", "block_vectors_i8"];
/// Marks a signature key as a `block_vectors_i8` rowid.
const I8_KEY: u64 = 1 << 63;
/// Above this largest rowid, files and indexes are built in the background;
/// above this many changed rows of a source, catching up is too.
const INLINE_LIMIT: i64 = 20_000;
const BUILD_PAGE: i64 = 2_000;
const FETCH_CHUNK: usize = 500;
/// Wait before building the index again, doubled after each failure.
const RETRY_FIRST: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 5_000 });
const RETRY_MAX: Duration = Duration::from_secs(300);
/// Hamming candidates re-scored per search, shared between its query vectors.
const COARSE_BUDGET: usize = 100_000;
const MIN_COARSE: usize = 8_000;
/// Exact comparisons per search, shared between its query vectors.
const POOL_BUDGET: usize = 2_000;
const MIN_POOL: usize = 200;
/// The same minimum per query vector when there are several. These are a
/// note's own block vectors, whose neighbours the signatures find far more
/// readily than those of typed text, and every extra row is a random read.
const UNIT_POOL: usize = 80;
/// With several query vectors, what they nominate is merged and only the rows
/// with the best estimated cosine are read exactly: this many note vectors and
/// block vectors.
const SHORTLIST_NOTES: usize = 200;
const SHORTLIST_BLOCKS: usize = 500;

const INDEXES: [(&str, &str); 4] = [
    ("idx_embeddings_updated", "embeddings(updated_at)"),
    ("idx_block_embeddings_updated", "block_embeddings(updated_at)"),
    ("idx_block_vectors_i8_updated", "block_vectors_i8(updated_at)"),
    (
        "idx_knowledge_notes_vault_live_updated",
        "knowledge_notes(vault_id, deleted, updated_at, id)",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct NoteHit {
    pub note_id: String,
    pub score: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockHit {
    pub note_id: String,
    pub block_id: String,
    pub score: f32,
}

/// One stored block of a note. `text` is `None` for int8 rows, which keep no
/// copy of the text.
#[derive(Clone, Debug)]
pub struct StoredBlock {
    pub block_id: String,
    pub text: Option<String>,
    pub vector: Vec<f32>,
}

/// Which rows of the shared database belong to this index.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    /// Vault root as a path id; empty means every row (tests, no vault).
    pub root: String,
    /// Model signature the provenance rows must carry; `None` skips the check.
    pub model: Option<String>,
    pub dims: usize,
}

impl Scope {
    /// Half-open path range of the vault.
    fn range(&self) -> Option<(String, String)> {
        if self.root.is_empty() {
            return None;
        }
        let separator = if self.root.contains('\\') { '\\' } else { '/' };
        let prefix = format!("{}{separator}", self.root.trim_end_matches(['/', '\\']));
        let end = crate::vault_tree::prefix_upper_bound(&prefix);
        Some((prefix, end))
    }
}

fn error(e: rusqlite::Error) -> String {
    format!("STORAGE_ERROR: {e}")
}

fn blob_vector(blob: &[u8]) -> Vec<f32> {
    blob.chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

/// Int8 form of a vector: `value ~= byte as i8 * scale`.
pub fn quantize(vector: &[f32]) -> (f32, Vec<u8>) {
    let largest = vector.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let scale = if largest > 0.0 { largest / 127.0 } else { 1.0 };
    let bytes = vector
        .iter()
        .map(|v| (v / scale).round().clamp(-127.0, 127.0) as i8 as u8)
        .collect();
    (scale, bytes)
}

pub fn dequantize(scale: f32, bytes: &[u8]) -> Vec<f32> {
    bytes.iter().map(|&b| b as i8 as f32 * scale).collect()
}

/// Adds the two nullable columns this engine needs on `block_vectors_i8`.
pub fn ensure_columns(conn: &Connection) -> Result<(), String> {
    for (column, kind) in [("updated_at", "INTEGER"), ("source_hash", "TEXT")] {
        let present: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('block_vectors_i8') WHERE name=?1)",
                [column],
                |r| r.get(0),
            )
            .map_err(error)?;
        if !present {
            let added = conn.execute_batch(&format!(
                "ALTER TABLE block_vectors_i8 ADD COLUMN {column} {kind}"
            ));
            if let Err(e) = added {
                // Another connection may have added it first.
                if !e.to_string().contains("duplicate column") {
                    return Err(error(e));
                }
            }
        }
    }
    Ok(())
}

fn index_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
        [name],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

pub(crate) fn create_indexes(conn: &Connection) -> Result<(), String> {
    for (name, on) in INDEXES {
        if index_exists(conn, name) {
            continue;
        }
        let _building = crate::db::IndexBuildGuard::new();
        let tx = crate::db::begin_immediate(conn)?;
        tx.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {name} ON {on}"))
            .map_err(error)?;
        tx.commit().map_err(error)?;
    }
    Ok(())
}

fn max_rowid(conn: &Connection, table: &str) -> Result<i64, String> {
    conn.query_row(
        &format!("SELECT COALESCE(MAX(rowid),0) FROM {table}"),
        [],
        |r| r.get(0),
    )
    .map_err(error)
}

fn unix_now(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT unixepoch()", [], |r| r.get(0))
        .map_err(error)
}

fn key_of(source: usize, rowid: i64) -> u64 {
    rowid as u64 | if source == BLOCKS_I8 { I8_KEY } else { 0 }
}

/// `(note_id, vector)` columns of one source table, int8 rows dequantized.
fn read_vector(row: &rusqlite::Row<'_>, source: usize) -> rusqlite::Result<Vec<f32>> {
    let blob: Vec<u8> = row.get("vector")?;
    Ok(if source == BLOCKS_I8 {
        dequantize(row.get::<_, f64>("scale")? as f32, &blob)
    } else {
        blob_vector(&blob)
    })
}

/// SQL testing that row `t` was produced by the current model (and, for int8
/// rows, from the content the provenance row records).
fn valid_sql(source: usize) -> &'static str {
    match source {
        NOTES => "EXISTS(SELECT 1 FROM knowledge_embedding_provenance p
                    WHERE p.path=t.note_id AND p.kind='note' AND p.model=?2)",
        BLOCKS_F32 => "EXISTS(SELECT 1 FROM knowledge_embedding_provenance p
                    WHERE p.path=t.note_id AND p.kind='block' AND p.model=?2)",
        _ => "EXISTS(SELECT 1 FROM knowledge_embedding_provenance p
                    WHERE p.path=t.note_id AND p.kind='block_i8' AND p.model=?2
                      AND (t.source_hash IS NULL OR p.hash=t.source_hash))
              AND NOT EXISTS(SELECT 1 FROM knowledge_embedding_provenance p
                    WHERE p.path=t.note_id AND p.kind='block')
              AND NOT EXISTS(SELECT 1 FROM block_embeddings b WHERE b.note_id=t.note_id)",
    }
}

/// Query for the rows named by a JSON array of rowids.
fn fetch_sql(source: usize, checked: bool) -> String {
    let columns = match source {
        NOTES => "t.rowid, t.note_id, '' AS block_id, t.vector",
        BLOCKS_F32 => "t.rowid, t.note_id, t.block_id, t.vector",
        _ => "t.rowid, t.note_id, t.block_id, t.scale, t.vector",
    };
    let valid = match (checked, source) {
        (true, _) => valid_sql(source),
        // The shadowing rule holds even without a model to compare.
        (false, BLOCKS_I8) => {
            "?2 IS NULL AND NOT EXISTS(SELECT 1 FROM block_embeddings b WHERE b.note_id=t.note_id)"
        }
        (false, _) => "?2 IS NULL",
    };
    format!(
        "SELECT {columns}, ({valid}) AS valid FROM {} t
         WHERE t.rowid IN (SELECT value FROM json_each(?1))",
        TABLES[source]
    )
}

/// Column saying whether a row belongs to the vault `[?n, ?m)`. It is judged
/// from `note_id`, so rows of other vaults are dropped without their vectors.
fn own(start: u8, end: u8) -> String {
    format!("(note_id >= ?{start} AND (?{end} IS NULL OR note_id < ?{end}))")
}

/// Rows changed since a mark, of every vault, counted up to `?3` per branch.
fn backlog_sql(source: usize) -> String {
    let table = TABLES[source];
    format!(
        "SELECT (SELECT count(*) FROM (SELECT 1 FROM {table} WHERE rowid > ?1 LIMIT ?3))
              + (SELECT count(*) FROM (SELECT 1 FROM {table}
                  WHERE updated_at >= ?2 AND +rowid <= ?1 LIMIT ?3))"
    )
}

/// Rows updated in second `?1` after rowid `?2`, up to the rowid mark `?3`.
fn same_second_sql(source: usize) -> String {
    format!(
        "SELECT rowid, updated_at, {} FROM {}
         WHERE updated_at = ?1 AND rowid > ?2 AND rowid <= ?3 ORDER BY rowid LIMIT ?4",
        own(5, 6),
        TABLES[source]
    )
}

/// Rows updated after second `?1`, up to the rowid mark `?2`.
fn later_seconds_sql(source: usize) -> String {
    format!(
        "SELECT rowid, updated_at, {} FROM {}
         WHERE updated_at > ?1 AND +rowid <= ?2 ORDER BY updated_at, rowid LIMIT ?3",
        own(4, 5),
        TABLES[source]
    )
}

/// Rows with a rowid beyond the mark.
fn new_rows_sql(source: usize) -> String {
    format!(
        "SELECT rowid, updated_at, {} FROM {} WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
        own(3, 4),
        TABLES[source]
    )
}

/// One page of a source table in rowid order, restricted to the vault.
fn page_sql(source: usize) -> String {
    let scale = if source == BLOCKS_I8 { "scale," } else { "" };
    format!(
        "SELECT rowid, note_id, {scale} vector FROM {}
         WHERE rowid > ?1 AND +note_id >= ?2 AND (?3 IS NULL OR +note_id < ?3)
         ORDER BY rowid LIMIT ?4",
        TABLES[source]
    )
}

/// Dot product in eight independent lanes, which the compiler vectorizes.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (a_chunks, b_chunks) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = a_chunks
        .remainder()
        .iter()
        .zip(b_chunks.remainder())
        .map(|(x, y)| x * y)
        .sum();
    for (x, y) in a_chunks.zip(b_chunks) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    lanes.iter().sum::<f32>() + tail
}

/// `1 / |v|`, or zero for a zero vector so its cosine comes out as zero.
fn inverse_norm(v: &[f32]) -> f32 {
    let norm = dot(v, v).sqrt();
    if norm > 0.0 {
        1.0 / norm
    } else {
        0.0
    }
}

pub struct VectorIndex {
    notes: Mutex<Store>,
    blocks: Mutex<Store>,
    scope: Scope,
    /// False until files and indexes exist; searches then see only the
    /// candidates their caller passes in.
    ready: AtomicBool,
    /// The index itself, for the catch-up thread.
    me: Weak<VectorIndex>,
    catching_up: AtomicBool,
    /// Rows read exactly for several query vectors, notes then blocks; zero
    /// reads everything nominated.
    shortlist: [AtomicUsize; 2],
    /// Scores every stored vector exactly, as the measurements' reference.
    #[cfg(test)]
    exhaustive: AtomicBool,
    /// Why the last build or catch-up failed, until one succeeds.
    failure: Mutex<Option<String>>,
    inline_limit: AtomicUsize,
    /// Vectors `sync` has loaded, on the caller's thread and on its own.
    loaded_inline: AtomicUsize,
    loaded_behind: AtomicUsize,
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl VectorIndex {
    fn formats(scope: &Scope) -> (Format, Format) {
        let format = |name, bits| Format {
            name,
            bits,
            dims: scope.dims,
            model: scope.model.clone().unwrap_or_default(),
        };
        (format("notes", NOTE_BITS), format("blocks", BLOCK_BITS))
    }

    fn with_stores(scope: Scope, notes: Store, blocks: Store, ready: bool) -> Arc<Self> {
        Arc::new_cyclic(|me| VectorIndex {
            notes: Mutex::new(notes),
            blocks: Mutex::new(blocks),
            scope,
            ready: AtomicBool::new(ready),
            me: me.clone(),
            catching_up: AtomicBool::new(false),
            shortlist: [SHORTLIST_NOTES, SHORTLIST_BLOCKS].map(AtomicUsize::new),
            #[cfg(test)]
            exhaustive: AtomicBool::new(false),
            failure: Mutex::new(None),
            inline_limit: AtomicUsize::new(INLINE_LIMIT as usize),
            loaded_inline: AtomicUsize::new(0),
            loaded_behind: AtomicUsize::new(0),
        })
    }

    /// An index held entirely in memory (in-memory databases).
    pub fn in_memory(conn: &Connection, scope: Scope) -> Result<Arc<Self>, String> {
        ensure_columns(conn)?;
        create_indexes(conn)?;
        let (notes, blocks) = Self::formats(&scope);
        let index = Self::with_stores(scope, Store::memory(notes), Store::memory(blocks), true);
        index.sync(conn)?;
        Ok(index)
    }

    /// Opens the signature files under `dir`, rebuilding missing or damaged
    /// ones: at once for small vaults, on a background thread otherwise.
    pub fn open(conn: &Connection, dir: &Path, scope: Scope) -> Result<Arc<Self>, String> {
        ensure_columns(conn)?;
        let (notes, blocks) = Self::formats(&scope);
        let (notes, notes_reason) = Store::open(dir, notes);
        let (blocks, blocks_reason) = Store::open(dir, blocks);
        for reason in [&notes_reason, &blocks_reason].into_iter().flatten() {
            log::info!("semantic signatures will be rebuilt: {reason}");
        }
        let stale = [notes_reason.is_some(), blocks_reason.is_some()];
        let missing_index = INDEXES.iter().any(|(name, _)| !index_exists(conn, name));
        let mut largest = 0;
        for table in TABLES {
            largest = largest.max(max_rowid(conn, table)?);
        }
        let inline = largest <= INLINE_LIMIT || (!missing_index && stale == [false, false]);
        let index = Self::with_stores(scope, notes, blocks, false);
        let database = conn.path().filter(|p| !p.is_empty()).map(PathBuf::from);
        let mut failed = false;
        if inline {
            match index.prepare(conn, stale) {
                // A search syncs again and reports what goes wrong then.
                Ok(()) => {
                    if let Err(e) = index.sync(conn) {
                        log::warn!("semantic index sync: {e}");
                    }
                    return Ok(index);
                }
                Err(e) if database.is_some() => {
                    index.record(Some(e));
                    failed = true;
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(database) = database {
            Self::prepare_behind(Arc::downgrade(&index), database, stale, failed)?;
        }
        Ok(index)
    }

    /// Builds on a thread of its own, trying again with a growing delay until it
    /// works or the index is dropped.
    fn prepare_behind(
        index: Weak<Self>,
        database: PathBuf,
        stale: [bool; 2],
        mut wait_first: bool,
    ) -> Result<(), String> {
        std::thread::Builder::new()
            .name("prism-semantic-index".into())
            .spawn(move || {
                let mut delay = RETRY_FIRST;
                loop {
                    if std::mem::replace(&mut wait_first, true) {
                        std::thread::sleep(delay);
                        delay = (delay * 2).min(RETRY_MAX);
                    }
                    let Some(index) = index.upgrade() else { break };
                    let built = Connection::open(&database)
                        .map_err(error)
                        .and_then(|conn| {
                            conn.busy_timeout(Duration::from_secs(120))
                                .map_err(error)?;
                            index.prepare(&conn, stale)?;
                            index.record(None);
                            if let Err(e) = index.sync(&conn) {
                                log::warn!("semantic index sync: {e}");
                            }
                            Ok(())
                        });
                    match built {
                        Ok(()) => break,
                        Err(e) => {
                            log::warn!("semantic index build: {e}");
                            index.record(Some(e));
                        }
                    }
                }
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn prepare(&self, conn: &Connection, stale: [bool; 2]) -> Result<(), String> {
        create_indexes(conn)?;
        if stale[0] {
            self.rebuild(conn, &self.notes, &[NOTES])?;
        }
        if stale[1] {
            self.rebuild(conn, &self.blocks, &[BLOCKS_F32, BLOCKS_I8])?;
        }
        self.ready.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn record(&self, failure: Option<String>) {
        if let Ok(mut slot) = self.failure.lock() {
            *slot = failure;
        }
    }

    /// Why the signature index is behind or missing, while that is so.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|slot| slot.clone())
    }

    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// Streams the source tables into a new generation. The store is only
    /// locked to publish it.
    fn rebuild(
        &self,
        conn: &Connection,
        store: &Mutex<Store>,
        sources: &[usize],
    ) -> Result<(), String> {
        let (dir, format, mut marks) = {
            let store = lock(store);
            let Some(dir) = store.dir().map(Path::to_path_buf) else {
                return Ok(());
            };
            (dir, store.format().clone(), store.marks)
        };
        let mut writer = Writer::create(&dir, &format)?;
        let (start, end) = self.scope.range().map_or((String::new(), None), |(s, e)| (s, Some(e)));
        for &source in sources {
            // Rows written from here on are picked up by the next sync.
            marks[source] = Mark {
                since: unix_now(conn)?,
                rowid: max_rowid(conn, TABLES[source])?,
            };
            let mut after = 0i64;
            loop {
                let mut stmt = conn.prepare_cached(&page_sql(source)).map_err(error)?;
                let mut rows = stmt
                    .query(params![after, start, end, BUILD_PAGE])
                    .map_err(error)?;
                let mut seen = 0;
                while let Some(row) = rows.next().map_err(error)? {
                    after = row.get(0).map_err(error)?;
                    seen += 1;
                    let vector = read_vector(row, source).map_err(error)?;
                    if vector.len() == format.dims {
                        writer.push(key_of(source, after), &signature(&vector, format.bits))?;
                    }
                }
                if seen < BUILD_PAGE {
                    break;
                }
            }
        }
        lock(store).publish(writer, marks)
    }

    /// Folds rows written since the last call into the signature delta. A large
    /// backlog is left to a background thread; searches use what is there.
    pub fn sync(&self, conn: &Connection) -> Result<(), String> {
        if !self.ready() || self.catching_up.load(Ordering::SeqCst) {
            return Ok(());
        }
        let limit = self.inline_limit.load(Ordering::Relaxed) as i64;
        // Only a database on disk can be opened a second time.
        let database = conn.path().filter(|p| !p.is_empty() && *p != ":memory:");
        for source in [NOTES, BLOCKS_F32, BLOCKS_I8] {
            if let Some(database) = database {
                if self.backlog(conn, source, limit)? > limit {
                    return self.catch_up_behind(PathBuf::from(database));
                }
            }
            self.sync_source(conn, source, &self.loaded_inline)?;
        }
        Ok(())
    }

    fn store_of(&self, source: usize) -> &Mutex<Store> {
        if source == NOTES {
            &self.notes
        } else {
            &self.blocks
        }
    }

    /// Rows of any vault changed since the mark, counted no further than needed.
    fn backlog(&self, conn: &Connection, source: usize, limit: i64) -> Result<i64, String> {
        let mark = lock(self.store_of(source)).marks[source];
        conn.prepare_cached(&backlog_sql(source))
            .and_then(|mut stmt| {
                stmt.query_row(params![mark.rowid, mark.since, limit + 1], |r| r.get(0))
            })
            .map_err(error)
    }

    fn catch_up_behind(&self, database: PathBuf) -> Result<(), String> {
        let Some(me) = self.me.upgrade() else {
            return Ok(());
        };
        if self.catching_up.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        std::thread::Builder::new()
            .name("prism-semantic-sync".into())
            .spawn(move || {
                let result = Connection::open(&database)
                    .map_err(error)
                    .and_then(|conn| {
                        conn.busy_timeout(Duration::from_secs(120))
                            .map_err(error)?;
                        for source in [NOTES, BLOCKS_F32, BLOCKS_I8] {
                            me.sync_source(&conn, source, &me.loaded_behind)?;
                        }
                        // Persist the marks, so a restart does not repeat this.
                        for store in [&me.notes, &me.blocks] {
                            lock(store).merge()?;
                        }
                        Ok(())
                    });
                if let Err(e) = &result {
                    log::warn!("semantic index catch-up: {e}");
                }
                // The next search starts another.
                me.record(result.err());
                me.catching_up.store(false, Ordering::SeqCst);
            })
            .map(|_| ())
            .map_err(|e| {
                self.catching_up.store(false, Ordering::SeqCst);
                e.to_string()
            })
    }

    /// Reads the changes of one source page by page, advancing its mark: first
    /// rows updated in place, then new rowids.
    fn sync_source(
        &self,
        conn: &Connection,
        source: usize,
        loaded: &AtomicUsize,
    ) -> Result<(), String> {
        let store = self.store_of(source);
        let mark = lock(store).marks[source];
        let started = unix_now(conn)?;
        let (start, end) = self
            .scope
            .range()
            .map_or((String::new(), None), |(s, e)| (s, Some(e)));
        // Changed rows as (rowid, updated_at, belongs to the vault).
        let page = |sql: String, values: &[&dyn rusqlite::ToSql]| {
            let mut stmt = conn.prepare_cached(&sql).map_err(error)?;
            let rows = stmt
                .query_map(values, |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                })
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            Ok::<_, String>(rows)
        };
        let mut newest = 0;
        let (mut second, mut after) = (mark.since, 0i64);
        loop {
            let mut rows = page(
                same_second_sql(source),
                params![second, after, mark.rowid, BUILD_PAGE, start, end],
            )?;
            if rows.is_empty() {
                rows = page(
                    later_seconds_sql(source),
                    params![second, mark.rowid, BUILD_PAGE, start, end],
                )?;
            }
            let Some(&(rowid, updated, _)) = rows.last() else {
                break;
            };
            (second, after) = (updated.unwrap_or(second), rowid);
            newest = newest.max(second);
            self.fold(conn, source, &rows, loaded)?;
            // Everything before this second has now been seen.
            let mut store = lock(store);
            store.marks[source].since = second.min(started);
        }
        let mut seen = mark.rowid;
        loop {
            let rows = page(new_rows_sql(source), params![seen, BUILD_PAGE, start, end])?;
            let Some(&(rowid, ..)) = rows.last() else {
                break;
            };
            seen = rowid;
            newest = rows
                .iter()
                .filter_map(|row| row.1)
                .fold(newest, i64::max);
            self.fold(conn, source, &rows, loaded)?;
            lock(store).marks[source].rowid = seen;
        }
        if newest > 0 {
            // Stay at the current second: more rows may still land in it.
            let mut store = lock(store);
            let since = &mut store.marks[source].since;
            *since = (*since).max((newest + 1).min(started));
        }
        Ok(())
    }

    /// Loads the vault's rows of one page and updates their signatures.
    fn fold(
        &self,
        conn: &Connection,
        source: usize,
        rows: &[(i64, Option<i64>, bool)],
        loaded: &AtomicUsize,
    ) -> Result<(), String> {
        let store = self.store_of(source);
        let format = lock(store).format().clone();
        let rowids: Vec<i64> = rows.iter().filter(|r| r.2).map(|r| r.0).collect();
        let mut fetch = conn
            .prepare_cached(&fetch_sql(source, false))
            .map_err(error)?;
        for chunk in rowids.chunks(FETCH_CHUNK) {
            let json = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
            let mut updates: Vec<(u64, Option<Vec<u64>>)> = Vec::with_capacity(chunk.len());
            let mut found = fetch
                .query(params![json, rusqlite::types::Null])
                .map_err(error)?;
            while let Some(row) = found.next().map_err(error)? {
                let rowid: i64 = row.get("rowid").map_err(error)?;
                let vector = read_vector(row, source).map_err(error)?;
                loaded.fetch_add(1, Ordering::Relaxed);
                let keep =
                    vector.len() == format.dims && row.get::<_, bool>("valid").map_err(error)?;
                updates.push((
                    key_of(source, rowid),
                    keep.then(|| signature(&vector, format.bits)),
                ));
            }
            let mut store = lock(store);
            for (key, update) in updates {
                match update {
                    Some(signature) => store.set(key, signature),
                    None => store.remove(key),
                }
            }
            store.merge_if_large()?;
        }
        Ok(())
    }

    /// Records each query takes from the Hamming scan into the second score.
    fn coarse(queries: usize) -> usize {
        (COARSE_BUDGET / queries.max(1)).max(MIN_COARSE)
    }

    fn pool(k: usize, queries: usize) -> usize {
        if queries <= 1 {
            k.saturating_mul(8).max(POOL_BUDGET).max(MIN_POOL)
        } else {
            k.saturating_mul(2)
                .max(POOL_BUDGET / queries)
                .max(UNIT_POOL)
        }
    }

    fn skip_keys(
        conn: &Connection,
        sources: &[usize],
        note: Option<&str>,
    ) -> Result<HashSet<u64>, String> {
        let mut skip = HashSet::new();
        let Some(note) = note else { return Ok(skip) };
        for &source in sources {
            let mut stmt = conn
                .prepare_cached(&format!(
                    "SELECT rowid FROM {} WHERE note_id=?1",
                    TABLES[source]
                ))
                .map_err(error)?;
            let rows = stmt
                .query_map([note], |r| r.get::<_, i64>(0))
                .map_err(error)?;
            for row in rows {
                skip.insert(key_of(source, row.map_err(error)?));
            }
        }
        Ok(skip)
    }

    /// Exact-scores the nominated keys against every query.
    /// Returns, per candidate, its note, block and per-query scores.
    fn score(
        &self,
        conn: &Connection,
        store: &Mutex<Store>,
        sources: &[usize],
        queries: &[&[f32]],
        k: usize,
        skip_note: Option<&str>,
    ) -> Result<Vec<(String, String, Vec<f32>)>, String> {
        let mut keys: HashSet<u64> = HashSet::new();
        let mut lap = Lap::start();
        if self.ready() {
            let skip = Self::skip_keys(conn, sources, skip_note)?;
            let store = lock(store);
            let probes: Vec<Probe> = queries
                .iter()
                .map(|q| Probe::new(q, store.format().bits))
                .collect();
            let pool = Self::pool(k, queries.len());
            let found = store.search(&probes, Self::coarse(queries.len()), pool, &skip);
            let limit = self.shortlist[usize::from(sources != [NOTES])].load(Ordering::Relaxed);
            if queries.len() > 1 && limit > 0 {
                keys.extend(Self::best_estimates(found, limit.max(k)));
            } else {
                keys.extend(found.into_iter().flatten().map(|hit| hit.0));
            }
        }
        lap.mark(if sources == [NOTES] { "note scan" } else { "block scan" });
        #[cfg(test)]
        if self.exhaustive.load(Ordering::Relaxed) {
            for &source in sources {
                let sql = format!("SELECT rowid FROM {}", TABLES[source]);
                let mut stmt = conn.prepare(&sql).map_err(error)?;
                let mut rows = stmt.query([]).map_err(error)?;
                while let Some(row) = rows.next().map_err(error)? {
                    keys.insert(key_of(source, row.get(0).map_err(error)?));
                }
            }
        }
        let range = self.scope.range();
        let norms: Vec<f32> = queries.iter().map(|q| inverse_norm(q)).collect();
        let mut out = Vec::with_capacity(keys.len());
        let mut gone: Vec<u64> = Vec::new();
        for &source in sources {
            let mut rowids: Vec<i64> = keys
                .iter()
                .filter(|&&key| (key & I8_KEY != 0) == (source == BLOCKS_I8))
                .map(|&key| (key & !I8_KEY) as i64)
                .collect();
            rowids.sort_unstable();
            if rowids.is_empty() {
                continue;
            }
            let mut stmt = conn
                .prepare_cached(&fetch_sql(source, self.scope.model.is_some()))
                .map_err(error)?;
            for chunk in rowids.chunks(FETCH_CHUNK) {
                let json = serde_json::to_string(chunk).map_err(|e| e.to_string())?;
                let mut missing: HashSet<i64> = chunk.iter().copied().collect();
                let mut rows = stmt
                    .query(params![json, self.scope.model])
                    .map_err(error)?;
                while let Some(row) = rows.next().map_err(error)? {
                    let rowid: i64 = row.get("rowid").map_err(error)?;
                    missing.remove(&rowid);
                    let note: String = row.get("note_id").map_err(error)?;
                    let inside = range
                        .as_ref()
                        .is_none_or(|(start, end)| note >= *start && note < *end);
                    if !inside
                        || skip_note == Some(note.as_str())
                        || !row.get::<_, bool>("valid").map_err(error)?
                    {
                        continue;
                    }
                    let vector = read_vector(row, source).map_err(error)?;
                    let norm = inverse_norm(&vector);
                    let scores = queries
                        .iter()
                        .zip(&norms)
                        .map(|(query, query_norm)| {
                            if query.len() != vector.len() {
                                return 0.0;
                            }
                            (dot(query, &vector) * query_norm * norm).clamp(0.0, 1.0)
                        })
                        .collect();
                    out.push((note, row.get("block_id").map_err(error)?, scores));
                }
                gone.extend(missing.into_iter().map(|rowid| key_of(source, rowid)));
            }
        }
        lap.mark(if sources == [NOTES] { "note fetch" } else { "block fetch" });
        if !gone.is_empty() {
            let mut store = lock(store);
            for key in gone {
                store.remove(key);
            }
        }
        Ok(out)
    }

    #[cfg(test)]
    pub(crate) fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn read_exactly(&self, notes: usize, blocks: usize) {
        self.shortlist[0].store(notes, Ordering::Relaxed);
        self.shortlist[1].store(blocks, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn read_everything(&self, on: bool) {
        self.exhaustive.store(on, Ordering::Relaxed);
    }

    /// The `limit` distinct keys with the highest estimate under any query.
    fn best_estimates(found: Vec<Vec<(u64, f32)>>, limit: usize) -> Vec<u64> {
        let mut best: HashMap<u64, f32> = HashMap::new();
        for (key, estimate) in found.into_iter().flatten() {
            let entry = best.entry(key).or_insert(estimate);
            *entry = entry.max(estimate);
        }
        let mut ranked: Vec<(u64, f32)> = best.into_iter().collect();
        let order = |a: &(u64, f32), b: &(u64, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
        if ranked.len() > limit {
            ranked.select_nth_unstable_by(limit, order);
            ranked.truncate(limit);
        }
        ranked.into_iter().map(|hit| hit.0).collect()
    }

    /// The `k` best candidates of every query, with each candidate's best score.
    fn best_per_query(
        candidates: &[(String, String, Vec<f32>)],
        queries: usize,
        k: usize,
    ) -> Vec<(usize, f32)> {
        let mut best: HashMap<usize, f32> = HashMap::new();
        for query in 0..queries {
            let mut order: Vec<usize> = (0..candidates.len()).collect();
            let rank = |a: &usize, b: &usize| {
                let (x, y) = (&candidates[*a], &candidates[*b]);
                y.2[query]
                    .total_cmp(&x.2[query])
                    .then_with(|| x.0.cmp(&y.0))
                    .then_with(|| x.1.cmp(&y.1))
            };
            if order.len() > k {
                order.select_nth_unstable_by(k, rank);
                order.truncate(k);
            }
            for index in order {
                let score = candidates[index].2[query];
                let entry = best.entry(index).or_insert(score);
                *entry = entry.max(score);
            }
        }
        best.into_iter().collect()
    }

    /// Notes nearest to any of `queries`: the best `k` per query, each with its
    /// best score, sorted by score.
    pub fn search_notes(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        skip_note: Option<&str>,
    ) -> Result<Vec<NoteHit>, String> {
        if k == 0 || queries.is_empty() {
            return Ok(Vec::new());
        }
        self.sync(conn)?;
        let candidates = self.score(conn, &self.notes, &[NOTES], queries, k, skip_note)?;
        let mut hits: Vec<NoteHit> = Self::best_per_query(&candidates, queries.len(), k)
            .into_iter()
            .map(|(index, score)| NoteHit {
                note_id: candidates[index].0.clone(),
                score,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.note_id.cmp(&b.note_id))
        });
        Ok(hits)
    }

    /// Blocks nearest to any of `queries`: the best `k` per query, each with its
    /// best score, sorted by score.
    pub fn search_blocks(
        &self,
        conn: &Connection,
        queries: &[&[f32]],
        k: usize,
        skip_note: Option<&str>,
    ) -> Result<Vec<BlockHit>, String> {
        if k == 0 || queries.is_empty() {
            return Ok(Vec::new());
        }
        self.sync(conn)?;
        let candidates = self.score(
            conn,
            &self.blocks,
            &[BLOCKS_F32, BLOCKS_I8],
            queries,
            k,
            skip_note,
        )?;
        let mut hits: Vec<BlockHit> = Self::best_per_query(&candidates, queries.len(), k)
            .into_iter()
            .map(|(index, score)| BlockHit {
                note_id: candidates[index].0.clone(),
                block_id: candidates[index].1.clone(),
                score,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.note_id.cmp(&b.note_id))
                .then_with(|| a.block_id.cmp(&b.block_id))
        });
        Ok(hits)
    }

    pub fn note_vector(&self, conn: &Connection, note_id: &str) -> Result<Option<Vec<f32>>, String> {
        Ok(self
            .rows_of(conn, NOTES, note_id)?
            .into_iter()
            .next()
            .map(|block| block.vector))
    }

    /// Stored blocks of a note in insertion order.
    pub fn note_blocks(&self, conn: &Connection, note_id: &str) -> Result<Vec<StoredBlock>, String> {
        let legacy = self.rows_of(conn, BLOCKS_F32, note_id)?;
        if !legacy.is_empty() {
            return Ok(legacy);
        }
        self.rows_of(conn, BLOCKS_I8, note_id)
    }

    fn rows_of(
        &self,
        conn: &Connection,
        source: usize,
        note_id: &str,
    ) -> Result<Vec<StoredBlock>, String> {
        // Callers pass candidates from vault-wide text and tag queries, so a
        // note of another vault must come back empty.
        if self
            .scope
            .range()
            .is_some_and(|(start, end)| note_id < start.as_str() || note_id >= end.as_str())
        {
            return Ok(Vec::new());
        }
        let columns = match source {
            NOTES => "'' AS block_id, NULL AS text, t.vector",
            BLOCKS_F32 => "t.block_id, t.text, t.vector",
            _ => "t.block_id, NULL AS text, t.scale, t.vector",
        };
        let valid = if self.scope.model.is_some() {
            valid_sql(source)
        } else {
            "?2 IS NULL"
        };
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {columns} FROM {} t WHERE t.note_id=?1 AND ({valid}) ORDER BY t.rowid",
                TABLES[source]
            ))
            .map_err(error)?;
        let rows = stmt
            .query_map(params![note_id, self.scope.model], |row| {
                Ok(StoredBlock {
                    block_id: row.get("block_id")?,
                    text: row.get("text")?,
                    vector: read_vector(row, source)?,
                })
            })
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        Ok(rows)
    }
}

/// Replaces a note's block vectors with int8 rows and records their provenance,
/// in one transaction.
///
/// The provenance kind is `block_i8`. Older builds on the same database read
/// only `block` and `block_embeddings`, so they see the note as not embedded
/// and embed it again. A `block` row therefore means such a build handled the
/// note later, and retires the int8 rows.
pub fn write_blocks(
    conn: &Connection,
    note_id: &str,
    blocks: &[(String, Vec<f32>)],
    content_hash: &str,
    model: &str,
) -> Result<(), String> {
    ensure_columns(conn)?;
    let tx = crate::db::begin_immediate(conn)?;
    for table in ["block_embeddings", "block_vectors_i8"] {
        tx.execute(&format!("DELETE FROM {table} WHERE note_id=?1"), [note_id])
            .map_err(error)?;
    }
    {
        let mut insert = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO block_vectors_i8
                   (note_id,block_id,scale,vector,updated_at,source_hash)
                 VALUES (?1,?2,?3,?4,unixepoch(),?5)",
            )
            .map_err(error)?;
        for (block_id, vector) in blocks {
            let (scale, bytes) = quantize(vector);
            insert
                .execute(params![note_id, block_id, scale as f64, bytes, content_hash])
                .map_err(error)?;
        }
    }
    tx.execute(
        "DELETE FROM knowledge_embedding_provenance WHERE path=?1 AND kind='block'",
        [note_id],
    )
    .map_err(error)?;
    tx.execute(
        "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES (?1,'block_i8',?2,?3)
         ON CONFLICT(path,kind) DO UPDATE SET hash=excluded.hash,model=excluded.model",
        params![note_id, content_hash, model],
    )
    .map_err(error)?;
    tx.commit().map_err(error)
}

/// Folder holding the signature files of a vault, beside the database.
pub fn signature_dir(conn: &Connection, root: &str) -> Option<PathBuf> {
    let database = conn.path().filter(|path| !path.is_empty() && *path != ":memory:")?;
    let vault: String = conn
        .query_row(
            "SELECT id FROM knowledge_vaults WHERE root=?1",
            [root],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()?;
    // Ids are UUIDs; refuse anything that could leave the folder.
    if vault.is_empty() || !vault.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(Path::new(database).parent()?.join("semantic").join(vault))
}

#[cfg(test)]
#[path = "vectors_tests.rs"]
mod tests;

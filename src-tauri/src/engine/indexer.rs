//! Bounded-concurrency vault indexing + self-write suppression mask.
//!
//! The full-vault scan runs in a small fixed worker pool (never fanning out
//! across every core) and streams files one worker at a time, so a large
//! vault is never buffered into memory wholesale and note contents never
//! cross the Tauri IPC boundary.
//!
//! Indexing is stat-first: the directory tree is walked once collecting
//! `(mtime_ns, size_bytes)` metadata without opening files. Only new or
//! modified files are read; unchanged notes are skipped completely.
//!
//! Machine-generated writes (link footers, H1 syncs, rename rewrites, bulk
//! relocations) register themselves in the self-write masks. The `notify`
//! watcher drops those events immediately instead of re-indexing in a loop.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use std::sync::mpsc as std_mpsc;
use tauri::Emitter;
use walkdir::WalkDir;

use crate::db;

/// Maximum number of files indexed concurrently. Kept small: every worker owns
/// its own SQLite connection and holds its current file in memory, so more
/// than ~4 workers mostly saturates the disk and bloats memory on big vaults.
pub const MAX_INDEX_WORKERS: usize = 4;

/// How long an app-initiated write stays masked from the watcher.
pub const SELF_WRITE_MASK_MS: u64 = 600;

/// Default TTL for directory-prefix masks (bulk moves/relocations).
pub const PREFIX_MASK_MS: u64 = 600_000;

/// Above this note count, bulk autosaves skip the giant Aho-Corasick mention
/// scan; `get_backlinks_for_note` discovers unlinked mentions on demand.
pub const MENTION_INDEX_LIMIT: usize = 25_000;

/// Thread-safe set of paths the app itself is about to (or just did) write.
/// The watcher drops events for these paths; entries are cleared by
/// [`suppress_self_write`] after [`SELF_WRITE_MASK_MS`].
static IGNORE_WRITES: OnceLock<Arc<RwLock<HashSet<PathBuf>>>> = OnceLock::new();

fn ignore_set() -> &'static Arc<RwLock<HashSet<PathBuf>>> {
    IGNORE_WRITES.get_or_init(|| Arc::new(RwLock::new(HashSet::new())))
}

/// Directory prefix masks (path, expiry) used during bulk folder moves.
static IGNORE_PREFIXES: OnceLock<Arc<RwLock<Vec<(PathBuf, Instant)>>>> = OnceLock::new();

fn prefix_set() -> &'static Arc<RwLock<Vec<(PathBuf, Instant)>>> {
    IGNORE_PREFIXES.get_or_init(|| Arc::new(RwLock::new(Vec::new())))
}

/// Paths queued for un-masking, each with the deadline it becomes eligible.
/// A single sweeper thread drains them, so bulk operations (H1 syncs, note
/// splits) never spawn one thread per write.
static PENDING_CLEARS: OnceLock<Mutex<Vec<(PathBuf, Instant)>>> = OnceLock::new();
static SWEEPER_STARTED: OnceLock<()> = OnceLock::new();

fn pending_clears() -> &'static Mutex<Vec<(PathBuf, Instant)>> {
    PENDING_CLEARS.get_or_init(|| Mutex::new(Vec::new()))
}

fn ensure_sweeper() {
    SWEEPER_STARTED.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(50));
            let now = Instant::now();
            {
                let mut pending = pending_clears().lock().unwrap_or_else(|e| e.into_inner());
                pending.retain(|(path, deadline)| {
                    if *deadline <= now {
                        clear_self_write(path);
                        false
                    } else {
                        true
                    }
                });
            }
            {
                let mut prefixes = prefix_set().write().unwrap_or_else(|e| e.into_inner());
                prefixes.retain(|(_, deadline)| *deadline > now);
            }
        });
        ()
    });
}

fn path_within_prefix(prefix: &Path, path: &Path) -> bool {
    if path == prefix {
        return true;
    }
    crate::path_util::relative_to(prefix, path).is_some()
}

/// Registers `path` as an app-initiated write so the watcher ignores it.
pub fn mark_self_write(path: &Path) {
    ignore_set()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf());
}

/// Masks a directory subtree (current + future paths under it) for the default
/// prefix TTL. Used during bulk relocations to suppress OS event storms.
pub fn mark_prefix(path: &Path) {
    suppress_prefix_self_write(path, PREFIX_MASK_MS);
}

/// Masks a directory subtree for `delay_ms`.
pub fn suppress_prefix_self_write(path: &Path, delay_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    let mut prefixes = prefix_set().write().unwrap_or_else(|e| e.into_inner());
    prefixes.retain(|(existing, _)| existing != path);
    prefixes.push((path.to_path_buf(), deadline));
    drop(prefixes);
    ensure_sweeper();
}

/// Clears all prefix masks (tests only).
#[allow(dead_code)]
pub fn clear_prefix_masks() {
    prefix_set()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// True when `path` is currently masked as an app-initiated write.
pub fn is_self_write(path: &Path) -> bool {
    if ignore_set()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(path)
    {
        return true;
    }
    let now = Instant::now();
    let prefixes = prefix_set().read().unwrap_or_else(|e| e.into_inner());
    prefixes
        .iter()
        .any(|(prefix, deadline)| *deadline > now && path_within_prefix(prefix, path))
}

/// Un-masks `path` (called after the self-write debounce window elapses).
pub fn clear_self_write(path: &Path) {
    ignore_set()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path);
}

/// Masks `path` and schedules its un-masking after `delay_ms`.
pub fn suppress_self_write(path: &Path, delay_ms: u64) {
    mark_self_write(path);
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    pending_clears()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((path.to_path_buf(), deadline));
    ensure_sweeper();
}

/// Metadata for an indexed note — deliberately *not* the note's content.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct IndexedFile {
    pub path: String,
    pub relative_path: String,
    pub name: String,
    pub title: String,
    pub updated_at: f64,
    #[serde(default)]
    pub mtime_ns: i64,
}

/// Result of a full vault index: note metadata plus every folder under the vault.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct IndexedVault {
    pub files: Vec<IndexedFile>,
    pub folders: Vec<String>,
    /// Canonical vault root after resolving mapped drives, symlinks and UNC
    /// spellings. Frontends persist this so every later command uses the same
    /// path identity as the index.
    #[serde(default)]
    pub vault_path: String,
}

/// Emitted while a vault index is running so the UI can show real progress
/// instead of an empty "No notes found" state.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexProgressEvent {
    pub vault_path: String,
    /// `scanning`, `indexing`, `cleaning`, `linking`, or `complete`.
    pub phase: String,
    pub processed: usize,
    pub total: usize,
    /// Full folder list, included on the first indexing event so the tree can
    /// render before the first note batch arrives.
    pub folders: Option<Vec<String>>,
}

/// Emitted incrementally while notes are indexed. The frontend merges these
/// metadata rows into the sidebar so large vaults become usable immediately.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexBatchEvent {
    pub vault_path: String,
    pub files: Vec<IndexedFile>,
    pub processed: usize,
    pub total: usize,
}

const STREAM_BATCH_NOTES: usize = 500;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

fn emit_index_progress(
    app: &tauri::AppHandle,
    vault_path: &str,
    phase: &str,
    processed: usize,
    total: usize,
    folders: Option<Vec<String>>,
) {
    let _ = app.emit(
        "vault-index-progress",
        IndexProgressEvent {
            vault_path: vault_path.to_string(),
            phase: phase.to_string(),
            processed,
            total,
            folders,
        },
    );
}

/// Incremental index outcome used by vault-tree reconciliation.
#[derive(Clone, Debug, Default)]
pub struct IndexOutcome {
    pub vault: Option<IndexedVault>,
    /// Changed note metadata, capped at 501 entries. Callers emit a single
    /// `vault-tree-resync` when `changed_count > 500`.
    pub added_or_changed: Vec<IndexedFile>,
    pub removed_paths: Vec<String>,
    pub added_folders: Vec<String>,
    pub removed_folders: Vec<String>,
    pub total_notes: usize,
    pub total_folders: usize,
    pub changed_count: usize,
    pub removed_count: usize,
    pub failed_count: usize,
    /// First 20 failed note paths (bad rows, unreadable files, non-UTF-8).
    pub failed_paths: Vec<String>,
}

// Number of note content reads performed by the indexer (tests assert 0 on
// an unchanged second run). Kept per test thread so parallel tests never
// contaminate each other's counts.
thread_local! {
    static CONTENT_READS: std::cell::RefCell<Arc<AtomicUsize>> =
        std::cell::RefCell::new(Arc::new(AtomicUsize::new(0)));
}

#[allow(dead_code)]
pub fn content_read_count() -> usize {
    CONTENT_READS.with(|counter| counter.borrow().load(Ordering::SeqCst))
}

#[allow(dead_code)]
pub fn reset_content_read_count() {
    CONTENT_READS.with(|counter| {
        *counter.borrow_mut() = Arc::new(AtomicUsize::new(0));
    });
}

fn is_hidden_component(name: &OsStr) -> bool {
    let value = name.to_string_lossy();
    value.starts_with('.') || value.eq_ignore_ascii_case("note metadata")
}

/// True for paths the vault scan must skip: dot-prefixed segments (hidden
/// files/folders, `.prism`, `.git`) and the extractor's sidecar folder
/// `note metadata/`.
pub fn is_hidden(path: &Path) -> bool {
    path.components().any(|c| {
        let s = c.as_os_str();
        is_hidden_component(s)
    })
}

/// Hidden check for a path inside `vault_root`: only vault-relative segments
/// are inspected, so a vault living under a dot-folder still receives events.
pub(crate) fn is_hidden_under(vault_root: &Path, path: &Path) -> bool {
    match crate::path_util::relative_to(vault_root, path) {
        Some(rel) => rel.components().any(|c| is_hidden_component(c.as_os_str())),
        None => false,
    }
}

fn is_markdown(path: &Path) -> bool {
    crate::path_util::is_markdown_path(path)
}

/// Compact scan entry: one absolute path string plus its stat pair. Names,
/// titles, relative paths and parent folders are derived on demand so a
/// million-note scan does not hold six copies of every path in memory.
struct TreeFile {
    path: String,
    mtime_ns: i64,
    size_bytes: i64,
}

impl TreeFile {
    fn path_buf(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }

    fn relative_slash(&self, root_key: &str) -> String {
        crate::vault_tree::relative_slashes_from_key(root_key, &self.path)
            .unwrap_or_else(|| {
                self.path
                    .trim_start_matches(['/', '\\'])
                    .to_string()
            })
    }

    fn relative_native(&self, root_key: &str) -> String {
        let slashed = self.relative_slash(root_key);
        if cfg!(windows) {
            slashed.replace('/', "\\")
        } else {
            slashed
        }
    }

    fn name(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn title(&self) -> String {
        Path::new(&self.path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn parent_rel(&self, root_key: &str) -> String {
        crate::vault_tree::parent_rel_of(&self.relative_slash(root_key))
    }

    fn updated_at(&self) -> f64 {
        self.mtime_ns as f64 / 1_000_000.0
    }

    fn indexed(&self, root_key: &str) -> IndexedFile {
        IndexedFile {
            path: self.path.clone(),
            relative_path: self.relative_native(root_key),
            name: self.name(),
            title: self.title(),
            updated_at: self.updated_at(),
            mtime_ns: self.mtime_ns,
        }
    }
}

struct TreeScan {
    folders: Vec<String>,
    files: Vec<TreeFile>,
    /// Absolute paths of files/folders whose metadata or directory listing
    /// failed. Notes below these prefixes must never be purged.
    failed_subtrees: Vec<String>,
    /// The vault root itself failed or disappeared during the walk: purge
    /// nothing at all.
    root_failed: bool,
}

fn normalized_abs(path: &Path) -> String {
    crate::path_util::path_id(path)
}

fn same_abs(a: &str, b: &str) -> bool {
    crate::path_util::compare_key(a) == crate::path_util::compare_key(b)
}

fn scan_tree(vault_path: &Path) -> TreeScan {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut failed_subtrees: Vec<String> = Vec::new();
    let root_id = normalized_abs(vault_path);
    let mut root_failed = match std::fs::metadata(vault_path) {
        Ok(meta) if meta.is_dir() => false,
        _ => true,
    };
    if !root_failed {
        for result in WalkDir::new(vault_path)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_hidden_component(e.file_name()))
        {
            let entry = match result {
                Ok(entry) => entry,
                Err(err) => {
                    if let Some(path) = err.path() {
                        let id = normalized_abs(path);
                        if err.depth() == 0 || same_abs(&id, &root_id) {
                            root_failed = true;
                        } else if !failed_subtrees.iter().any(|p| same_abs(p, &id)) {
                            failed_subtrees.push(id);
                        }
                    } else {
                        // An unattributable walk error is indistinguishable
                        // from an unreadable root: never risk a purge.
                        root_failed = true;
                    }
                    continue;
                }
            };
            let path = entry.path();
            if entry.depth() == 0 {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(_) => {
                    let id = normalized_abs(path);
                    if !failed_subtrees.iter().any(|p| same_abs(p, &id)) {
                        failed_subtrees.push(id);
                    }
                    continue;
                }
            };
            if meta.is_dir() {
                if let Ok(rel) = path.strip_prefix(vault_path) {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if !rel.is_empty() {
                        folders.push(rel);
                    }
                }
                continue;
            }
            if !meta.is_file() || !is_markdown(path) {
                continue;
            }
            let Some(name) = path.file_name() else {
                continue;
            };
            if is_hidden_component(name) {
                continue;
            }
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
                .unwrap_or(0);
            let size_bytes = meta.len().min(i64::MAX as u64) as i64;
            files.push(TreeFile {
                // Normalized absolute path (no Windows `\\?\` verbatim prefix) for
                // command responses, delta events and SQLite identities.
                path: normalized_abs(path),
                mtime_ns,
                size_bytes,
            });
        }
    }
    if !vault_path.is_dir() {
        root_failed = true;
    }
    if root_failed {
        folders.clear();
        files.clear();
    }
    folders.sort();
    folders.dedup();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    TreeScan {
        folders,
        files,
        failed_subtrees,
        root_failed,
    }
}

/// Streams the vault directory into a sorted list of POSIX-style relative
/// folder paths (includes empty folders, skips hidden/sidecar folders).
#[allow(dead_code)]
fn collect_folder_paths(vault_path: &Path) -> Vec<String> {
    scan_tree(vault_path).folders
}

/// Streams the vault directory into a sorted list of markdown paths.
#[allow(dead_code)]
fn collect_markdown_paths(vault_path: &Path) -> Vec<PathBuf> {
    scan_tree(vault_path)
        .files
        .into_iter()
        .map(|f| f.path_buf())
        .collect()
}

/// Counts markdown files up to `cap`, stopping the walk early.
pub fn count_markdown_capped(vault_path: &Path, cap: usize) -> usize {
    let mut count = 0usize;
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden_component(e.file_name()))
        .filter_map(Result::ok)
    {
        if entry.depth() == 0 || is_hidden_component(entry.file_name()) {
            continue;
        }
        if entry.file_type().is_file() && is_markdown(entry.path()) {
            count += 1;
            if count >= cap {
                break;
            }
        }
    }
    count
}

fn path_under_prefix(path: &str, prefix: &str) -> bool {
    let path = crate::path_util::compare_key(path);
    let prefix = crate::path_util::compare_key(prefix);
    path == prefix
        || (path.len() > prefix.len()
            && path.starts_with(&prefix)
            && path.as_bytes()[prefix.len()] == b'/')
}

fn under_any_prefix(path: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| path_under_prefix(path, prefix))
}

const UNREADABLE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS index_unreadable_files(
    vault_id TEXT NOT NULL,
    path TEXT NOT NULL,
    mtime_ns INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    PRIMARY KEY(vault_id, path)
)";

fn ensure_unreadable_table(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(UNREADABLE_TABLE_SQL)
        .map_err(|e| e.to_string())
}

fn load_unreadable_stats(
    conn: &rusqlite::Connection,
    vault_id: &str,
) -> Result<HashMap<String, (i64, i64)>, String> {
    let mut stmt = conn
        .prepare("SELECT path, mtime_ns, size_bytes FROM index_unreadable_files WHERE vault_id=?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![vault_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for row in rows {
        let (path, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
        out.insert(path, (mtime_ns, size_bytes));
    }
    Ok(out)
}

fn record_unreadable_stat(
    conn: &rusqlite::Connection,
    vault_id: &str,
    path: &str,
    mtime_ns: i64,
    size_bytes: i64,
) {
    let _ = conn.execute(
        "INSERT INTO index_unreadable_files(vault_id, path, mtime_ns, size_bytes)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(vault_id, path) DO UPDATE SET
            mtime_ns=excluded.mtime_ns, size_bytes=excluded.size_bytes",
        rusqlite::params![vault_id, path, mtime_ns, size_bytes],
    );
}

fn clear_unreadable_stat(conn: &rusqlite::Connection, vault_id: &str, path: &str) {
    let _ = conn.execute(
        "DELETE FROM index_unreadable_files WHERE vault_id=?1 AND path=?2",
        rusqlite::params![vault_id, path],
    );
}

/// A batch is flushed at 8 MB of text, 500 notes, or 250 ms — whichever comes
/// first — so memory stays bounded and writes never starve saves for long.
const BATCH_MAX_NOTES: usize = 500;
const BATCH_MAX_BYTES: usize = 8 * 1024 * 1024;
const BATCH_MAX_MS: u64 = 250;
/// Cap on changed/removed detail carried in `IndexOutcome`; above 500 changes
/// callers emit a single `vault-tree-resync` instead of per-note deltas.
const OUTCOME_DETAIL_CAP: usize = 501;

struct PreparedNote {
    path_str: String,
    title: String,
    aliases: Vec<String>,
    content: String,
    mtime_ns: i64,
    size_bytes: i64,
    parent_rel: String,
    targets: Vec<String>,
    was_unreadable: bool,
}

enum NoteWork {
    Note(PreparedNote),
    Failed {
        path: String,
        error: String,
        unreadable_stat: Option<(i64, i64)>,
    },
}

struct FailureSummary {
    count: usize,
    paths: Vec<String>,
    first_errors: Vec<String>,
}

impl FailureSummary {
    fn new() -> Self {
        Self {
            count: 0,
            paths: Vec::new(),
            first_errors: Vec::new(),
        }
    }

    fn record(&mut self, path: String, error: String) {
        self.count += 1;
        if self.paths.len() < 20 {
            self.paths.push(path);
            self.first_errors.push(error);
        }
    }
}

fn apply_note_in_tx(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    note: &PreparedNote,
) -> Result<(), String> {
    db::upsert_note_with_stat_in_tx(
        conn,
        &note.path_str,
        &note.title,
        &note.path_str,
        &note.aliases,
        Some(note.mtime_ns),
        Some(note.size_bytes),
        Some(&note.parent_rel),
    )?;
    let (_, changed) = crate::knowledge::sync_in_tx(
        conn,
        &scope.vault_id,
        &note.path_str,
        &note.content,
    )?;
    db::set_knowledge_note_stat_in_tx(
        conn,
        &scope.vault_id,
        &note.path_str,
        Some(note.mtime_ns),
        Some(note.size_bytes),
        Some(&note.parent_rel),
    )?;
    if changed {
        let _ = db::sync_note_tags_in_tx(conn, &note.path_str, &note.content);
    }
    db::update_links_flat_in_tx(conn, &note.path_str, &note.targets)?;
    // Bulk indexing stores explicit wikilinks only; building the Aho-Corasick
    // mention dictionary for a million-note vault is not viable.
    if note.was_unreadable {
        clear_unreadable_stat(conn, &scope.vault_id, &note.path_str);
    }
    // Keep the deterministic resolved edge cache in sync for this note.
    let _ = conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1",
        rusqlite::params![note.path_str],
    );
    Ok(())
}

fn indexed_from_note(note: &PreparedNote, root_key: &str) -> IndexedFile {
    let file = TreeFile {
        path: note.path_str.clone(),
        mtime_ns: note.mtime_ns,
        size_bytes: note.size_bytes,
    };
    file.indexed(root_key)
}

/// Applies one batch of note upserts/syncs in a single transaction with a
/// savepoint per note, so one bad note never fails the batch or the run.
/// Returns metadata for successfully applied notes.
fn write_index_batch(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    batch: Vec<PreparedNote>,
    failures: &mut FailureSummary,
) -> Result<Vec<IndexedFile>, String> {
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let mut changed = Vec::new();
    for note in batch {
        let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
        match apply_note_in_tx(&savepoint, scope, &note) {
            Ok(()) => {
                savepoint.commit().map_err(|e| e.to_string())?;
                changed.push(indexed_from_note(&note, root_key));
            }
            Err(error) => {
                let _ = savepoint.rollback();
                failures.record(note.path_str.clone(), error);
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(changed)
}

fn load_folder_set(conn: &rusqlite::Connection, root_key: &str) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare("SELECT rel_path FROM vault_folders WHERE vault_root=?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![root_key], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<HashSet<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Stat-first incremental index of a vault using an existing SQLite connection.
pub fn index_vault_with_conn(
    vault_path: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexOutcome, String> {
    index_vault_with_conn_inner(vault_path, conn, scope, job, None, true)
}

fn flush_note_batch(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    batch: Vec<PreparedNote>,
    failures: &mut FailureSummary,
    changed_files: &mut Vec<IndexedFile>,
    changed_count: &mut usize,
    pending_files: &mut Vec<IndexedFile>,
    processed_notes: &mut usize,
    base_processed: usize,
    total: usize,
    suppress_batches: bool,
    app: Option<&tauri::AppHandle>,
    vault_events: &str,
    job: Option<&crate::knowledge::jobs::JobContext>,
    last_progress: &mut Instant,
    last_batch_emit: &mut Instant,
) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    if let Some(job) = job {
        job.check()?;
    }
    let batch_len = batch.len();
    let changed = {
        let _mutation = crate::knowledge::operations::lock()?;
        write_index_batch(conn, scope, root_key, batch, failures)?
    };
    *changed_count += changed.len();
    *processed_notes += batch_len;
    let processed = (base_processed + *processed_notes).min(total);
    let now = Instant::now();
    for file in changed {
        if changed_files.len() < OUTCOME_DETAIL_CAP {
            changed_files.push(file.clone());
        }
        if app.is_some() && !suppress_batches {
            pending_files.push(file);
        }
    }
    if let Some(app_events) = app {
        if !suppress_batches
            && (pending_files.len() >= STREAM_BATCH_NOTES
                || now.duration_since(*last_batch_emit) >= PROGRESS_INTERVAL)
        {
            if !pending_files.is_empty() {
                let _ = app_events.emit(
                    "vault-index-batch",
                    IndexBatchEvent {
                        vault_path: vault_events.to_string(),
                        files: std::mem::take(pending_files),
                        processed,
                        total,
                    },
                );
            }
            *last_batch_emit = now;
        }
        if now.duration_since(*last_progress) >= PROGRESS_INTERVAL {
            let fraction = if total == 0 {
                0.0
            } else {
                0.5 * (processed as f64 / total as f64)
            };
            if let Some(job) = job {
                let _ = job.progress(fraction);
            }
            emit_index_progress(
                app_events,
                vault_events,
                "indexing",
                processed,
                total,
                None,
            );
            *last_progress = now;
        }
    }
    Ok(())
}

fn purge_missing_path(
    conn: &rusqlite::Connection,
    vault_id: &str,
    id: &str,
) -> Result<(), String> {
    crate::knowledge::remove(conn, id)?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM notes WHERE id=?1 OR path=?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM backlinks WHERE source_path=?1 OR target_path=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM links WHERE source=?1 OR target=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1 OR target=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM denied_links WHERE note_path=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM note_history_deltas WHERE note_path=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM note_history_base WHERE note_path=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM knowledge_embedding_provenance WHERE path=?1",
        rusqlite::params![id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM index_unreadable_files WHERE vault_id=?1 AND path=?2",
        rusqlite::params![vault_id, id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

fn scan_contains(files: &[TreeFile], id: &str) -> bool {
    files
        .binary_search_by(|file| file.path.as_str().cmp(id))
        .is_ok()
}

/// Deletes index rows for notes missing from disk, scoped to the active
/// vault and skipping anything below a failed/unreadable subtree.
fn purge_missing_notes(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    files: &[TreeFile],
    failed_subtrees: &[String],
) -> Result<(), String> {
    let prefix = crate::vault_tree::vault_path_prefix(root_key);
    let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
    let mut last = String::new();
    loop {
        let ids: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM notes
                     WHERE id >= ?1 AND id < ?2 AND id > ?3
                     ORDER BY id LIMIT 1000",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    rusqlite::params![prefix, prefix_upper, last],
                    |r| r.get::<_, String>(0),
                )
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if ids.is_empty() {
            break;
        }
        last = ids.last().cloned().unwrap_or_default();
        let missing: Vec<String> = ids
            .into_iter()
            .filter(|id| !under_any_prefix(id, failed_subtrees) && !scan_contains(files, id))
            .collect();
        if missing.is_empty() {
            continue;
        }
        let _mutation = crate::knowledge::operations::lock()?;
        for id in missing {
            purge_missing_path(conn, &scope.vault_id, &id)?;
        }
    }

    // Knowledge rows can exist without a legacy `notes` counterpart.
    let mut last_path = String::new();
    loop {
        let paths: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT path FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0
                       AND path >= ?2 AND path < ?3 AND path > ?4
                     ORDER BY path LIMIT 1000",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    rusqlite::params![scope.vault_id, prefix, prefix_upper, last_path],
                    |r| r.get::<_, String>(0),
                )
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        if paths.is_empty() {
            break;
        }
        last_path = paths.last().cloned().unwrap_or_default();
        let missing: Vec<String> = paths
            .into_iter()
            .filter(|path| {
                !under_any_prefix(path, failed_subtrees) && !scan_contains(files, path)
            })
            .collect();
        if missing.is_empty() {
            continue;
        }
        let _mutation = crate::knowledge::operations::lock()?;
        for path in missing {
            crate::knowledge::remove(conn, &path)?;
        }
    }
    Ok(())
}

fn index_vault_with_conn_inner(
    vault_path: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    job: Option<&crate::knowledge::jobs::JobContext>,
    app: Option<&tauri::AppHandle>,
    include_full_vault: bool,
) -> Result<IndexOutcome, String> {
    let root = crate::path_util::resolve_vault_root(vault_path)
        .unwrap_or_else(|_| scope.root.clone());
    let root_key = crate::vault_tree::vault_root_key(&scope.root);

    // Repair rows written by older builds before the scan: a note saved through
    // `canonicalize` on Windows could exist as `\\?\C:\...`, a mixed-separator
    // variant, and the native path. Those are three SQLite rows (the unique
    // constraint compares exact strings) and therefore three graph nodes.
    // Rows written under an alias root (mapped drive / symlink) are rekeyed
    // first so their ids, history and embeddings survive the transition.
    crate::knowledge::reconcile_vault_aliases(conn, &scope.vault_id, &scope.root)?;
    crate::knowledge::reconcile_paths(conn, &scope.vault_id)?;
    ensure_unreadable_table(conn)?;
    let unreadable_stats = load_unreadable_stats(conn, &scope.vault_id)?;
    let old_folders = load_folder_set(conn, &root_key)?;

    let vault_path_text = root.to_string_lossy().into_owned();
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "scanning", 0, 0, None);
    }
    let scan = scan_tree(&root);
    if scan.root_failed {
        let prefix = crate::vault_tree::vault_path_prefix(&root_key);
        let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
        let existing_total: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE id >= ?1 AND id < ?2",
                rusqlite::params![prefix, prefix_upper],
                |r| r.get(0),
            )
            .unwrap_or(0)
            .max(0);
        let vault = include_full_vault.then(|| IndexedVault {
            files: Vec::new(),
            folders: Vec::new(),
            vault_path: vault_path_text.clone(),
        });
        return Ok(IndexOutcome {
            vault,
            added_or_changed: Vec::new(),
            removed_paths: Vec::new(),
            added_folders: Vec::new(),
            removed_folders: Vec::new(),
            total_notes: existing_total as usize,
            total_folders: old_folders.len(),
            changed_count: 0,
            removed_count: 0,
            failed_count: 0,
            failed_paths: Vec::new(),
        });
    }

    let total = scan.files.len();
    if let Some(app) = app {
        emit_index_progress(
            app,
            &vault_path_text,
            "indexing",
            0,
            total,
            Some(scan.folders.clone()),
        );
    }

    let prefix = crate::vault_tree::vault_path_prefix(&root_key);
    let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
    let mut read_indices: Vec<usize> = Vec::new();
    let mut removed_paths: Vec<String> = Vec::new();
    let mut removed_count = 0usize;
    {
        let mut stmt = conn
            .prepare(
                "SELECT n.id, n.mtime_ns, n.size_bytes
                 FROM notes n
                 JOIN knowledge_notes k ON k.path = n.id AND k.deleted=0 AND k.vault_id=?3
                 WHERE n.mtime_ns IS NOT NULL AND n.size_bytes IS NOT NULL
                   AND n.id >= ?1 AND n.id < ?2
                 ORDER BY n.id",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![prefix, prefix_upper, scope.vault_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut file_idx = 0usize;
        for row in rows {
            let (id, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
            while file_idx < scan.files.len() && scan.files[file_idx].path.as_str() < id.as_str()
            {
                let file = &scan.files[file_idx];
                if unreadable_stats.get(&file.path) != Some(&(file.mtime_ns, file.size_bytes)) {
                    read_indices.push(file_idx);
                }
                file_idx += 1;
            }
            if file_idx < scan.files.len() && scan.files[file_idx].path == id {
                let file = &scan.files[file_idx];
                let stat_changed = (file.mtime_ns, file.size_bytes) != (mtime_ns, size_bytes);
                if stat_changed
                    && unreadable_stats.get(&file.path)
                        != Some(&(file.mtime_ns, file.size_bytes))
                {
                    read_indices.push(file_idx);
                }
                file_idx += 1;
            } else if !under_any_prefix(&id, &scan.failed_subtrees) {
                removed_count += 1;
                if removed_paths.len() < OUTCOME_DETAIL_CAP {
                    removed_paths.push(id);
                }
            }
        }
        while file_idx < scan.files.len() {
            let file = &scan.files[file_idx];
            if unreadable_stats.get(&file.path) != Some(&(file.mtime_ns, file.size_bytes)) {
                read_indices.push(file_idx);
            }
            file_idx += 1;
        }
    }

    let suppress_batches = read_indices
        .len()
        .saturating_add(removed_count)
        > BATCH_MAX_NOTES;
    let mut failures = FailureSummary::new();
    let mut changed_files: Vec<IndexedFile> = Vec::new();
    let mut changed_count = 0usize;
    let mut pending_files: Vec<IndexedFile> = Vec::new();
    let base_processed = total.saturating_sub(read_indices.len());
    let mut processed_notes = 0usize;
    let mut last_progress = Instant::now();
    let mut last_batch_emit = Instant::now();

    if !read_indices.is_empty() {
        let (tx, rx) = std_mpsc::sync_channel::<NoteWork>(4);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let workers = MAX_INDEX_WORKERS.min(2).min(read_indices.len());
        let read_counter = CONTENT_READS.with(|counter| counter.borrow().clone());
        std::thread::scope(|threads| -> Result<(), String> {
            for _ in 0..workers {
                let tx = tx.clone();
                let next = &next;
                let files = &scan.files;
                let read_indices = &read_indices;
                let root_key = &root_key;
                let unreadable = &unreadable_stats;
                let job_read = job.cloned();
                let read_counter = Arc::clone(&read_counter);
                threads.spawn(move || {
                    loop {
                        if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                            break;
                        }
                        let pos = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&file_idx) = read_indices.get(pos) else {
                            break;
                        };
                        let file = &files[file_idx];
                        read_counter.fetch_add(1, Ordering::SeqCst);
                        let path = file.path_buf();
                        let work = match std::fs::read(&path) {
                            Ok(bytes) => match String::from_utf8(bytes) {
                                Ok(content) => {
                                    let aliases = crate::watcher::extract_aliases(&content);
                                    let targets = db::extract_applied_links(&content);
                                    NoteWork::Note(PreparedNote {
                                        path_str: file.path.clone(),
                                        title: file.title(),
                                        aliases,
                                        content,
                                        mtime_ns: file.mtime_ns,
                                        size_bytes: file.size_bytes,
                                        parent_rel: file.parent_rel(root_key),
                                        targets,
                                        was_unreadable: unreadable.contains_key(&file.path),
                                    })
                                }
                                Err(error) => NoteWork::Failed {
                                    path: file.path.clone(),
                                    error: format!("not valid UTF-8: {error}"),
                                    unreadable_stat: Some((file.mtime_ns, file.size_bytes)),
                                },
                            },
                            Err(error) => NoteWork::Failed {
                                path: file.path.clone(),
                                error: format!("read failed: {error}"),
                                unreadable_stat: None,
                            },
                        };
                        if tx.send(work).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            let mut batch: Vec<PreparedNote> = Vec::new();
            let mut batch_bytes = 0usize;
            let mut batch_started = Instant::now();
            loop {
                if !batch.is_empty()
                    && (batch.len() >= BATCH_MAX_NOTES
                        || batch_bytes >= BATCH_MAX_BYTES
                        || batch_started.elapsed() >= Duration::from_millis(BATCH_MAX_MS))
                {
                    let taken = std::mem::take(&mut batch);
                    batch_bytes = 0;
                    batch_started = Instant::now();
                    flush_note_batch(
                        conn,
                        scope,
                        &root_key,
                        taken,
                        &mut failures,
                        &mut changed_files,
                        &mut changed_count,
                        &mut pending_files,
                        &mut processed_notes,
                        base_processed,
                        total,
                        suppress_batches,
                        app,
                        &vault_path_text,
                        job,
                        &mut last_progress,
                        &mut last_batch_emit,
                    )?;
                }
                let received = if batch.is_empty() {
                    rx.recv().map_err(|_| ())
                } else {
                    let remaining = Duration::from_millis(BATCH_MAX_MS)
                        .saturating_sub(batch_started.elapsed());
                    rx.recv_timeout(remaining).map_err(|_| ())
                };
                match received {
                    Ok(NoteWork::Note(note)) => {
                        if batch.is_empty() {
                            batch_started = Instant::now();
                        }
                        batch_bytes += note.content.len();
                        batch.push(note);
                    }
                    Ok(NoteWork::Failed {
                        path,
                        error,
                        unreadable_stat,
                    }) => {
                        failures.record(path.clone(), error);
                        if let Some((mtime_ns, size_bytes)) = unreadable_stat {
                            record_unreadable_stat(
                                conn,
                                &scope.vault_id,
                                &path,
                                mtime_ns,
                                size_bytes,
                            );
                        }
                    }
                    Err(()) => {
                        if batch.is_empty() {
                            break;
                        }
                        let taken = std::mem::take(&mut batch);
                        batch_bytes = 0;
                        batch_started = Instant::now();
                        flush_note_batch(
                            conn,
                            scope,
                            &root_key,
                            taken,
                            &mut failures,
                            &mut changed_files,
                            &mut changed_count,
                            &mut pending_files,
                            &mut processed_notes,
                            base_processed,
                            total,
                            suppress_batches,
                            app,
                            &vault_path_text,
                            job,
                            &mut last_progress,
                            &mut last_batch_emit,
                        )?;
                    }
                }
            }
            Ok(())
        })?;
    }

    if failures.count > 0 {
        log::warn!(
            "index_vault: {} note(s) failed (first {}: {:?})",
            failures.count,
            failures.paths.len(),
            failures.paths
        );
    }

    if let Some(app) = app {
        if !suppress_batches && !pending_files.is_empty() {
            let _ = app.emit(
                "vault-index-batch",
                IndexBatchEvent {
                    vault_path: vault_path_text.clone(),
                    files: pending_files,
                    processed: total,
                    total,
                },
            );
        }
        emit_index_progress(app, &vault_path_text, "indexing", total, total, None);
    }
    if let Some(job) = job {
        job.check()?;
        job.progress(0.5)?;
    }
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "cleaning", total, total, None);
    }

    // Phase 2: purge index rows for notes missing from disk (bounded, scoped
    // to this vault, never below an unreadable subtree).
    purge_missing_notes(
        conn,
        scope,
        &root_key,
        &scan.files,
        &scan.failed_subtrees,
    )?;

    let new_folder_set: HashSet<String> = scan.folders.iter().cloned().collect();
    let (added_folders, removed_folders) = if !scan.failed_subtrees.is_empty() {
        // The walk did not see everything below the failed subtrees. Keep the
        // existing folder rows/counts intact rather than deleting or
        // undercounting folders we could not read.
        (Vec::new(), Vec::new())
    } else {
        let mut parent_counts: HashMap<String, i64> = HashMap::new();
        for file in &scan.files {
            let parent = file.parent_rel(&root_key);
            if !parent.is_empty() {
                *parent_counts.entry(parent).or_insert(0) += 1;
            }
        }
        let need_rebuild_folders =
            changed_count > 0 || removed_count > 0 || old_folders != new_folder_set;
        if need_rebuild_folders {
            let _mutation = crate::knowledge::operations::lock()?;
            crate::vault_tree::rebuild_vault_folders_counts(
                conn,
                &root_key,
                &scan.folders,
                &parent_counts,
            )?;
        }
        let mut added_folders: Vec<String> = new_folder_set
            .iter()
            .filter(|folder| !old_folders.contains(*folder))
            .cloned()
            .collect();
        added_folders.sort();
        let mut removed_folders: Vec<String> = old_folders
            .iter()
            .filter(|folder| !new_folder_set.contains(*folder))
            .cloned()
            .collect();
        removed_folders.sort();
        (added_folders, removed_folders)
    };

    if let Some(job) = job {
        job.check()?;
        job.progress(1.0)?;
    }
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "linking", total, total, None);
        emit_index_progress(app, &vault_path_text, "complete", total, total, None);
        if include_full_vault
            && changed_count.saturating_add(removed_count) > BATCH_MAX_NOTES
        {
            crate::vault_tree::emit_tree_resync(
                app,
                Some(conn),
                &scope.root,
                &root_key,
                "bulk",
            );
        }
    }

    let vault = if include_full_vault {
        let mut results: Vec<IndexedFile> = scan
            .files
            .iter()
            .map(|file| file.indexed(&root_key))
            .collect();
        results.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        Some(IndexedVault {
            files: results,
            folders: scan.folders.clone(),
            vault_path: vault_path_text,
        })
    } else {
        None
    };
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(IndexOutcome {
        vault,
        added_or_changed: changed_files,
        removed_paths,
        added_folders,
        removed_folders,
        total_notes: scan.files.len(),
        total_folders: scan.folders.len(),
        changed_count,
        removed_count,
        failed_count: failures.count,
        failed_paths: failures.paths,
    })
}

/// Stat-first incremental vault index (activates the vault, opens the DB, and
/// skips reading every unchanged file by matching `(mtime_ns, size_bytes)`).
/// Background callers do not build the full note list.
pub fn index_vault_incremental(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexOutcome, String> {
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let scope = crate::knowledge::activate(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    index_vault_with_conn_inner(&resolved, &conn, &scope, job, Some(&app_handle), false)
}

/// Public full-vault index returning note metadata + folder list.
pub fn index_vault(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexedVault, String> {
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let resolved_text = resolved.to_string_lossy().into_owned();
    let scope = crate::knowledge::activate(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    let outcome = index_vault_with_conn_inner(
        &resolved,
        &conn,
        &scope,
        job,
        Some(&app_handle),
        true,
    )?;
    Ok(outcome.vault.unwrap_or(IndexedVault {
        files: Vec::new(),
        folders: Vec::new(),
        vault_path: resolved_text,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn empty_folders_are_collected() {
        let dir = std::env::temp_dir().join(format!("prism_idx_test_{}", std::process::id()));
        let root = dir.join("vault");
        std::fs::create_dir_all(root.join("Projects/Empty")).unwrap();
        std::fs::create_dir_all(root.join("Projects/Book")).unwrap();
        std::fs::write(root.join("note.md"), "# note").unwrap();
        std::fs::write(root.join("Projects/Book/ch1.md"), "# ch1").unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();

        let folders = collect_folder_paths(&root);
        assert!(folders.contains(&"Projects".to_string()));
        assert!(folders.contains(&"Projects/Empty".to_string()));
        assert!(folders.contains(&"Projects/Book".to_string()));
        assert!(!folders.iter().any(|f| f.contains(".obsidian")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_and_metadata_paths_are_ignored() {
        assert!(is_hidden(Path::new("/vault/.obsidian/plugins/x.md")));
        assert!(is_hidden(Path::new("/vault/.hidden.md")));
        assert!(is_hidden(Path::new("/vault/.prism/recovery.db")));
        assert!(is_hidden(Path::new("/vault/.git/HEAD")));
        assert!(is_hidden(Path::new(
            "/vault/Books/note metadata/foo.md.meta.json"
        )));
        assert!(is_hidden(Path::new("/vault/note metadata/foo.md")));
        assert!(is_hidden(Path::new("/vault/Note Metadata/foo.md")));
        assert!(!is_hidden(Path::new("/vault/Books/foo.md")));
        assert!(!is_hidden(Path::new("/vault/note.md")));
    }

    #[test]
    fn stat_first_incremental_index_skips_unchanged_files_and_tracks_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("FolderA/Sub")).unwrap();
        std::fs::create_dir_all(root.join("Empty")).unwrap();
        std::fs::write(root.join("Root.md"), "# Root\n\nBody").unwrap();
        let a = root.join("FolderA/Intro.md");
        let b = root.join("FolderA/Sub/Deep.md");
        std::fs::write(&a, "# Intro\n\nBody").unwrap();
        std::fs::write(&b, "# Deep\n\nBody").unwrap();

        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };

        reset_content_read_count();
        let first = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), 3, "first index reads every note once");
        assert_eq!(first.total_notes, 3);
        assert_eq!(first.total_folders, 3);
        assert!(first.added_or_changed.len() == 3);

        let folders: Vec<(String, i64, i64)> = {
            let root_key = crate::vault_tree::vault_root_key(&root);
            let mut stmt = database
                .conn
                .prepare(
                    "SELECT rel_path, direct_folder_count, direct_note_count
                     FROM vault_folders WHERE vault_root=?1 ORDER BY rel_path",
                )
                .unwrap();
            stmt.query_map([root_key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(
            folders,
            vec![
                ("Empty".to_string(), 0, 0),
                ("FolderA".to_string(), 1, 1),
                ("FolderA/Sub".to_string(), 0, 1),
            ]
        );

        // Second run: every file matches (mtime_ns, size_bytes) so no contents
        // are read at all.
        reset_content_read_count();
        let second = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), 0, "second index must skip all reads");
        assert_eq!(second.total_notes, 3);
        assert!(second.added_or_changed.is_empty());
        assert!(second.removed_paths.is_empty());

        // Touching one note re-reads only that note.
        std::fs::write(&a, "# Intro\n\nChanged body").unwrap();
        reset_content_read_count();
        let third = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), 1);
        assert_eq!(third.added_or_changed.len(), 1);

        // Deleting one note updates folder counts + reports removal.
        std::fs::remove_file(&b).unwrap();
        reset_content_read_count();
        let fourth = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), 0);
        assert_eq!(fourth.removed_paths.len(), 1);
        let remaining: i64 = {
            let root_key = crate::vault_tree::vault_root_key(&root);
            database
                .conn
                .query_row(
                    "SELECT direct_note_count FROM vault_folders
                     WHERE vault_root=?1 AND rel_path='FolderA/Sub'",
                    [root_key],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(remaining, 0);
    }

    fn setup_vault(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, db::Database, crate::knowledge::Scope) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for (rel, content) in files {
            let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, content).unwrap();
        }
        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        (dir, root, database, scope)
    }

    #[test]
    fn non_utf8_note_is_reported_once_and_not_reread() {
        let (_dir, root, database, scope) = setup_vault(&[("Good.md", "# Good")]);
        std::fs::write(root.join("Bad.md"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
        reset_content_read_count();
        let first =
            index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(first.failed_count, 1, "non-UTF-8 file is reported");
        assert_eq!(first.failed_paths.len(), 1);
        assert!(first.failed_paths[0].ends_with("Bad.md"));
        assert_eq!(content_read_count(), 2);
        let good: i64 = database
            .conn
            .query_row(
                "SELECT count(*) FROM notes WHERE title='Good'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(good, 1);

        reset_content_read_count();
        let second =
            index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), 0, "non-UTF-8 stat must be remembered");
        assert_eq!(second.failed_count, 0);
        assert!(second.failed_paths.is_empty());
    }

    #[test]
    fn one_bad_note_does_not_fail_run_and_reports_first_twenty() {
        let mut files: Vec<(String, String)> = Vec::new();
        files.push(("Good1.md".into(), "# Good1".into()));
        files.push(("Good2.md".into(), "# Good2".into()));
        for i in 0..25 {
            files.push((format!("bad{i:02}.md"), format!("# bad{i:02}")));
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let (_dir, root, database, scope) = setup_vault(&refs);
        database
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_bad BEFORE INSERT ON notes
                 WHEN NEW.title GLOB 'bad*'
                 BEGIN SELECT RAISE(ABORT, 'bad note'); END;",
            )
            .unwrap();
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(outcome.failed_count, 25);
        assert_eq!(outcome.failed_paths.len(), 20, "report only the first 20 paths");
        assert!(!outcome.failed_paths.iter().any(|p| p.contains("Good")));
        let good: i64 = database
            .conn
            .query_row(
                "SELECT count(*) FROM notes WHERE title GLOB 'Good*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(good, 2, "healthy notes still commit");
    }

    #[test]
    fn missing_root_purges_nothing() {
        let (_dir, root, database, scope) =
            setup_vault(&[("A.md", "# A"), ("Folder/B.md", "# B")]);
        let first =
            index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(first.total_notes, 2);
        std::fs::remove_dir_all(&root).unwrap();
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert!(outcome.removed_paths.is_empty());
        assert_eq!(outcome.removed_count, 0);
        let remaining: i64 = database
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 2, "a missing root must never purge the index");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subtree_notes_are_not_purged() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root, database, scope) =
            setup_vault(&[("A.md", "# A"), ("Locked/B.md", "# B")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let locked = root.join("Locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(outcome.removed_paths.is_empty());
        let remaining: i64 = database
            .conn
            .query_row("SELECT count(*) FROM notes WHERE title='B'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1, "notes below an unreadable folder must survive");
    }

    #[test]
    fn bulk_index_keeps_explicit_wikilinks_only_and_caps_outcome_detail() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for i in 0..505 {
            std::fs::write(
                root.join(format!("Note{i:03}.md")),
                format!("# Note{i:03}\n\n[[Target]] and plain Target mention."),
            )
            .unwrap();
        }
        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(outcome.changed_count, 505);
        assert_eq!(outcome.added_or_changed.len(), OUTCOME_DETAIL_CAP);
        let links: i64 = database
            .conn
            .query_row("SELECT count(*) FROM links WHERE target='Target'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(links, 505, "explicit wikilinks are stored");
        let backlinks: i64 = database
            .conn
            .query_row("SELECT count(*) FROM backlinks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(backlinks, 0, "bulk indexing must not build mention backlinks");
    }
}

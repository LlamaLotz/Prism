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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use std::sync::mpsc as std_mpsc;
use tauri::Emitter;
use walkdir::WalkDir;

use crate::db;

/// How long an app-initiated write stays masked from the watcher.
pub const SELF_WRITE_MASK_MS: u64 = 600;

/// How long a held mask stays on after its guard is dropped, for the events of
/// the last file operations.
pub const MASK_LINGER_MS: u64 = 1_500;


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
                        // A folder masked by itself hides only its own event.
                        if crate::path_util::is_markdown_path(path) {
                            mask_ended(path);
                        }
                        false
                    } else {
                        true
                    }
                });
            }
            {
                let mut prefixes = prefix_set().write().unwrap_or_else(|e| e.into_inner());
                prefixes.retain(|(path, deadline)| {
                    let on = *deadline > now;
                    if !on {
                        mask_ended(path);
                    }
                    on
                });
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

/// Masks a directory subtree for `delay_ms`, or for longer if it already is.
pub fn suppress_prefix_self_write(path: &Path, delay_ms: u64) {
    let mut deadline = Instant::now() + Duration::from_millis(delay_ms);
    let mut prefixes = prefix_set().write().unwrap_or_else(|e| e.into_inner());
    prefixes.retain(|(existing, until)| {
        let other = existing != path;
        if !other {
            deadline = deadline.max(*until);
        }
        other
    });
    prefixes.push((path.to_path_buf(), deadline));
    drop(prefixes);
    ensure_sweeper();
}

/// Masks that last as long as the work that holds them, by holder.
static HELD_MASKS: OnceLock<RwLock<Vec<(u64, PathBuf)>>> = OnceLock::new();
static NEXT_HOLD: AtomicU64 = AtomicU64::new(0);

fn held_masks() -> &'static RwLock<Vec<(u64, PathBuf)>> {
    HELD_MASKS.get_or_init(|| RwLock::new(Vec::new()))
}

/// Keeps places (and everything below them) masked while it lives.
#[must_use]
pub struct MaskGuard {
    id: u64,
    paths: Vec<PathBuf>,
}

/// Masks `paths` for as long as the guard is kept: the duration of a job that
/// writes there, however long that is.
pub fn hold_mask(paths: &[PathBuf]) -> MaskGuard {
    let id = NEXT_HOLD.fetch_add(1, Ordering::Relaxed);
    held_masks()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .extend(paths.iter().map(|path| (id, path.clone())));
    MaskGuard {
        id,
        paths: paths.to_vec(),
    }
}

/// Also runs when the job fails or panics.
impl Drop for MaskGuard {
    fn drop(&mut self) {
        // The timed mask is on before the held one goes, so there is no gap.
        for path in &self.paths {
            suppress_prefix_self_write(path, MASK_LINGER_MS);
        }
        held_masks()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
    }
}

/// Places whose mask has ended and that nobody has compared with the index yet.
/// The events of changes that others made while the mask was on were dropped.
static ENDED_MASKS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn ended_masks() -> &'static Mutex<HashSet<PathBuf>> {
    ENDED_MASKS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn mask_ended(path: &Path) {
    ended_masks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf());
}

/// Takes the places below `root` whose masks have ended. A place that is masked
/// again, by itself or from a parent, waits for that mask to end too.
pub fn take_ended_masks(root: &Path) -> Vec<PathBuf> {
    let mut ended = ended_masks().lock().unwrap_or_else(|e| e.into_inner());
    if ended.is_empty() {
        return Vec::new();
    }
    let mut due: Vec<PathBuf> = ended
        .iter()
        .filter(|path| crate::path_util::relative_to(root, path).is_some() && !is_self_write(path))
        .cloned()
        .collect();
    for path in &due {
        ended.remove(path);
    }
    due.sort();
    due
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
    if held_masks()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(_, held)| path_within_prefix(held, path))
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
    /// Notes found on disk, also when `files` is left out.
    #[serde(default)]
    pub total_notes: usize,
    /// The vault is above `MASSIVE_VAULT_NOTES`: `files` and `folders` are
    /// empty and the caller pages through `get_vault_tree_snapshot`.
    #[serde(default)]
    pub truncated: bool,
}

/// Above this many notes no command returns the whole note list. Matches
/// `MASSIVE_VAULT_THRESHOLD` in the app.
pub const MASSIVE_VAULT_NOTES: usize = 10_000;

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
    /// Set with phase `error` when a background index failed.
    pub error: Option<String>,
}

/// Tells the app that a background index failed.
pub(crate) fn emit_index_failure(app: &tauri::AppHandle, vault_path: &str, error: &str) {
    let _ = app.emit(
        "vault-index-progress",
        IndexProgressEvent {
            vault_path: vault_path.to_string(),
            phase: "error".into(),
            processed: 0,
            total: 0,
            folders: None,
            error: Some(error.to_string()),
        },
    );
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
            error: None,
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
    /// Notes whose file was renamed to another letter case: (old, new).
    pub moved_paths: Vec<(String, String)>,
    pub added_folders: Vec<String>,
    pub removed_folders: Vec<String>,
    /// Folders had counts that no list above accounts for.
    pub recounted: bool,
    pub total_notes: usize,
    pub total_folders: usize,
    pub changed_count: usize,
    pub removed_count: usize,
    pub failed_count: usize,
    /// First 20 failed note paths (bad rows, unreadable files, non-UTF-8).
    pub failed_paths: Vec<String>,
    /// The vault folder itself could not be read; nothing was changed.
    pub root_failed: bool,
    /// This run was (or resumed) the vault's first index.
    pub first_index: bool,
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

fn scan_tree(vault_path: &Path, stale: &dyn Fn() -> bool) -> TreeScan {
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
            .enumerate()
        {
            let (seen, result) = result;
            // The caller discards a scan it asked to stop.
            if seen % 1024 == 0 && stale() {
                break;
            }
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
    scan_tree(vault_path, &|| false).folders
}

/// Streams the vault directory into a sorted list of markdown paths.
#[allow(dead_code)]
fn collect_markdown_paths(vault_path: &Path) -> Vec<PathBuf> {
    scan_tree(vault_path, &|| false)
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
/// Folder repairs per hold of the mutation lock; each is two indexed updates.
const MISFILED_CHUNK: usize = 100;
/// A checkpoint costs less the longer its pages are written over, but whoever
/// commits next with more than 4 MB in the log runs one itself. So a short
/// interval while saves arrive: for `SAVING_FOR` after the last one.
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);
const CHECKPOINT_INTERVAL_SAVING: Duration = Duration::from_millis(200);
const SAVING_FOR: Duration = Duration::from_secs(5);
const WAL_TRUNCATE_ABOVE: u64 = 32 * 1024 * 1024;
const WAL_TRUNCATE_WAIT: Duration = Duration::from_millis(50);
/// Failed truncations in a row before the next one waits for the interval.
/// Readers that only overlap rarely make that many fail.
const WAL_TRUNCATE_TRIES: u32 = 8;
/// How many [`CheckpointsOutsideLock`] exist.
static BULK_WRITERS: AtomicUsize = AtomicUsize::new(0);

/// While bulk work runs it checkpoints its own log. A connection opened then
/// must not do that in the middle of a save.
pub(crate) fn bulk_writes_running() -> bool {
    BULK_WRITERS.load(Ordering::SeqCst) > 0
}

#[cfg(test)]
thread_local! {
    /// Lets a test cut a pass into many short batches.
    static TEST_BATCH_NOTES: std::cell::Cell<usize> =
        const { std::cell::Cell::new(BATCH_MAX_NOTES) };
}

/// Notes after which the pass commits a batch.
fn batch_max_notes() -> usize {
    #[cfg(test)]
    return TEST_BATCH_NOTES.with(|notes| notes.get());
    #[cfg(not(test))]
    BATCH_MAX_NOTES
}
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
    // `sync_in_tx` synced the tags of the path it stores.
    if changed && crate::path_util::path_id(Path::new(&note.path_str)) != note.path_str {
        let _ = db::sync_note_tags_in_tx(conn, &note.path_str, &note.content);
    }
    db::update_links_flat_in_tx(conn, &note.path_str, &note.targets)?;
    // Bulk indexing stores explicit wikilinks only; building the Aho-Corasick
    // mention dictionary for a million-note vault is not viable.
    if note.was_unreadable {
        clear_unreadable_stat(conn, &scope.vault_id, &note.path_str);
    }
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

fn file_mtime_size(meta: &std::fs::Metadata) -> (i64, i64) {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    let size_bytes = meta.len().min(i64::MAX as u64) as i64;
    (mtime_ns, size_bytes)
}

fn file_stat_matches(path_str: &str, mtime_ns: i64, size_bytes: i64) -> bool {
    match std::fs::metadata(Path::new(path_str)) {
        Ok(meta) => file_mtime_size(&meta) == (mtime_ns, size_bytes),
        Err(_) => false,
    }
}

fn file_is_definitely_missing(path_str: &str) -> bool {
    matches!(
        std::fs::symlink_metadata(Path::new(path_str)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

struct BatchWriteResult {
    changed: Vec<IndexedFile>,
    retry: Vec<String>,
}

/// Applies one batch of note upserts/syncs in a single transaction, so one bad
/// note never fails the batch or the run. A note whose file stat changed (or
/// vanished) since it was read is skipped and returned for a fresh re-read
/// instead of overwriting a newer save.
///
/// A savepoint makes the full-text index write its pending terms to the
/// database, several times the cost of the note itself. So notes are applied
/// without one, and only a slice in which a note failed is undone and applied
/// again with a savepoint per note.
fn write_index_batch(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    batch: impl IntoIterator<Item = PreparedNote>,
    failures: &mut FailureSummary,
) -> Result<BatchWriteResult, String> {
    let started = Instant::now();
    let tx = crate::db::begin_immediate(conn)?;
    let mut applied = Vec::new();
    let mut retry = Vec::new();
    let mut failed = false;
    for note in batch {
        if !file_stat_matches(&note.path_str, note.mtime_ns, note.size_bytes) {
            retry.push(note.path_str);
            continue;
        }
        failed = apply_note_in_tx(&tx, scope, &note).is_err();
        applied.push(note);
        if failed || crate::knowledge::operations::slice_over(started.elapsed()) {
            break;
        }
    }
    let mut changed = Vec::new();
    if failed {
        tx.rollback().map_err(|e| e.to_string())?;
        let mut tx = crate::db::begin_immediate(conn)?;
        for note in &applied {
            let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
            match apply_note_in_tx(&savepoint, scope, note) {
                Ok(()) => {
                    savepoint.commit().map_err(|e| e.to_string())?;
                    changed.push(indexed_from_note(note, root_key));
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    failures.record(note.path_str.clone(), error);
                }
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
    } else {
        tx.commit().map_err(|e| e.to_string())?;
        changed.extend(applied.iter().map(|note| indexed_from_note(note, root_key)));
    }
    Ok(BatchWriteResult { changed, retry })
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

/// Whether an earlier pass stopped while it was writing the folder rows.
fn folder_tree_half_written(conn: &rusqlite::Connection, vault_id: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM maintenance_state WHERE vault_id=?1 AND task='folder_tree')",
        [vault_id],
        |row| row.get(0),
    )
    .map_err(|e| e.to_string())
}

/// Writes the folder rows in slices. Until the last one is in, a note says
/// that they have to be written again.
fn write_folder_tree(
    conn: &rusqlite::Connection,
    vault_id: &str,
    root_key: &str,
    folders: &[String],
    note_counts: &HashMap<String, i64>,
    preserved: &[String],
    since: usize,
) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES(?1,'folder_tree','writing',NULL,unixepoch())",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    crate::vault_tree::rebuild_vault_folders_preserving_subtrees(
        conn,
        root_key,
        folders,
        note_counts,
        preserved,
        Some(since),
    )?;
    conn.execute(
        "DELETE FROM maintenance_state WHERE vault_id=?1 AND task='folder_tree'",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Stat-first incremental index of a vault using an existing SQLite connection.
pub fn index_vault_with_conn(
    vault_path: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexOutcome, String> {
    index_vault_with_conn_inner(vault_path, conn, scope, job, None, Some(MASSIVE_VAULT_NOTES), &|| false)
}

/// Fails once the vault being indexed is no longer the active one.
fn stop_if_stale(stale: &dyn Fn() -> bool) -> Result<(), String> {
    if stale() {
        return Err("VAULT_CHANGED: The vault changed while indexing".into());
    }
    Ok(())
}

/// A commit that fills the write-ahead log also copies it into the database,
/// which takes far longer than the commit. While this exists the connection
/// leaves that to [`CheckpointsOutsideLock::run`], called between slices. One
/// instance covers a whole pass, so the interval holds across short batches.
pub(crate) struct CheckpointsOutsideLock<'a> {
    conn: &'a rusqlite::Connection,
    wal: Option<PathBuf>,
    last: Instant,
    lock_calls: usize,
    saving_until: Instant,
    pub(crate) saving_interval: Duration,
    /// The log, kept open: it is read between all slices, and on Windows a
    /// virus scanner may look through a file each time it is opened.
    log: Option<std::fs::File>,
    /// The log's salts and number of frames at the last checkpoint.
    at_last: Option<([u8; 8], i64)>,
    /// Truncations in a row that readers did not let go for in time.
    truncate_failures: u32,
    closing: bool,
}

impl<'a> CheckpointsOutsideLock<'a> {
    pub(crate) fn new(conn: &'a rusqlite::Connection) -> Result<Self, String> {
        conn.execute_batch("PRAGMA wal_autocheckpoint=0")
            .map_err(|e| e.to_string())?;
        BULK_WRITERS.fetch_add(1, Ordering::SeqCst);
        Ok(Self {
            conn,
            wal: conn
                .path()
                .filter(|path| !path.is_empty())
                .map(|path| PathBuf::from(format!("{path}-wal"))),
            last: Instant::now(),
            lock_calls: crate::knowledge::operations::lock_calls(),
            saving_until: Instant::now(),
            saving_interval: CHECKPOINT_INTERVAL_SAVING,
            log: None,
            at_last: None,
            truncate_failures: 0,
            closing: false,
        })
    }

    /// The caller does not hold the mutation lock.
    pub(crate) fn run(&mut self) {
        // Each call syncs the database to disk, so not after every slice.
        let calls = crate::knowledge::operations::lock_calls();
        if calls != self.lock_calls {
            self.lock_calls = calls;
            self.saving_until = Instant::now() + SAVING_FOR;
        }
        let interval = if Instant::now() < self.saving_until {
            self.saving_interval
        } else {
            CHECKPOINT_INTERVAL
        };
        // A round of the log that passed the size limit is not left for the
        // interval, or what a fast disk writes meanwhile would set its size.
        let over = self.log_round().is_some_and(|(_, over)| over)
            // A failed truncation is tried again at once. After many a reader
            // is staying, and writers should not wait on it each time.
            && (self.truncate_failures < WAL_TRUNCATE_TRIES
                || self.last.elapsed() >= CHECKPOINT_INTERVAL_SAVING);
        if !over && self.last.elapsed() < interval {
            return;
        }
        self.checkpoint();
        self.last = Instant::now();
    }

    /// The log starts over at its first write after a checkpoint that copied
    /// all of it, unless a reader still uses it. So one that was checkpointed,
    /// written to again and has not started over is held back by readers, and
    /// only a truncation, which waits for them, ends that. One that starts over
    /// is left alone: truncating holds the write lock for the length of a sync.
    ///
    /// With readers that are always active, but none for long, the log therefore
    /// holds at most `WAL_TRUNCATE_ABOVE` plus what is written between a few
    /// calls of [`Self::run`]: up to the call that first finds it past the
    /// limit, the one that finds it held, and one more for each truncation the
    /// readers outlast, `WAL_TRUNCATE_TRIES` at most. That does not depend on
    /// how long the pass runs, and on the disk only through how much one slice
    /// writes. A reader that stays lets the log grow for as long as it stays.
    fn checkpoint(&mut self) {
        // Passive: it never waits for another connection, and what it cannot
        // copy now stays in the log for the next call.
        let Some(mut frames) = self.copy_log() else {
            return;
        };
        let round = self.log_round();
        let held = matches!(
            (self.at_last, round),
            (Some((salts, before)), Some((now, true))) if salts == now && frames > before
        );
        // What a save commits while that copy runs also keeps the log from
        // starting over, and is no sign of a reader. A short second copy takes
        // it in.
        if !held && matches!(round, Some((_, true))) {
            frames = self.copy_log().unwrap_or(frames);
        }
        self.at_last = round.map(|(salts, _)| (salts, frames));
        // A pass that ends leaves no large file behind.
        if !(held || self.closing && self.log_length() > WAL_TRUNCATE_ABOVE) {
            return;
        }
        let Ok(timeout) = self
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
        else {
            return;
        };
        // Writers wait while this waits for the readers, hence so short.
        if self.conn.busy_timeout(WAL_TRUNCATE_WAIT).is_ok() {
            let busy = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            });
            if matches!(busy, Ok(0)) {
                self.truncate_failures = 0;
                self.at_last = None;
            } else {
                self.truncate_failures += 1;
            }
            let _ = self
                .conn
                .busy_timeout(Duration::from_millis(timeout.max(0) as u64));
        }
    }

    /// Copies what it can of the log into the database, and says how many
    /// frames the log held.
    fn copy_log(&self) -> Option<i64> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| r.get(1))
            .inspect_err(|error| log::warn!("Index checkpoint failed: {error}"))
            .ok()
    }

    fn log_length(&self) -> u64 {
        self.wal
            .as_ref()
            .and_then(|wal| std::fs::metadata(wal).ok())
            .map_or(0, |meta| meta.len())
    }

    /// The salts of the log's current round, which change when it starts over,
    /// and whether this round has written past the size limit. The file length
    /// says neither: a log that started over keeps its old length.
    fn log_round(&mut self) -> Option<([u8; 8], bool)> {
        use std::io::{Read, Seek, SeekFrom};
        if self.log.is_none() {
            self.log = std::fs::File::open(self.wal.as_ref()?).ok();
        }
        let mut file = self.log.as_ref()?;
        // Header: the page size at 8, the salts at 16. Each frame is a header of
        // 24 bytes, with the salts of its round at 8, and one page.
        let mut header = [0; 32];
        file.seek(SeekFrom::Start(0)).ok()?;
        file.read_exact(&mut header).ok()?;
        let salts: [u8; 8] = header[16..24].try_into().ok()?;
        let frame = 24 + u64::from(u32::from_be_bytes(header[8..12].try_into().ok()?));
        let at_limit = 32 + WAL_TRUNCATE_ABOVE / frame * frame;
        let mut there = [0; 8];
        let over = file.seek(SeekFrom::Start(at_limit + 8)).is_ok()
            && file.read_exact(&mut there).is_ok()
            && there == salts;
        Some((salts, over))
    }
}

impl Drop for CheckpointsOutsideLock<'_> {
    fn drop(&mut self) {
        // Also after a pass that failed or became stale.
        self.closing = true;
        self.checkpoint();
        BULK_WRITERS.fetch_sub(1, Ordering::SeqCst);
        let _ = self.conn.execute_batch("PRAGMA wal_autocheckpoint=1000");
    }
}

/// How many threads read note files. On Windows the first open of a new file
/// takes milliseconds, most likely while a virus scanner looks at it, and that
/// wait is not processor work. Few cores get few threads, which also do the
/// parsing.
fn reader_count(cores: usize, files: usize) -> usize {
    (cores * 2 / 3).clamp(2, 8).min(files)
}

/// Bytes of notes that were read, or are being read, and that the writer has
/// not taken yet. A single note larger than the limit goes through alone.
struct ReadBudget {
    /// Bytes held, and whether the writer has stopped.
    state: Mutex<(u64, bool)>,
    freed: std::sync::Condvar,
    limit: u64,
}

impl ReadBudget {
    fn new(limit: u64) -> Self {
        Self {
            state: Mutex::new((0, false)),
            freed: std::sync::Condvar::new(),
            limit,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, (u64, bool)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for room. False once [`Self::close`] was called.
    fn acquire(&self, bytes: u64) -> bool {
        let mut state = self
            .freed
            .wait_while(self.state(), |(held, closed)| {
                !*closed && *held > 0 && held.saturating_add(bytes) > self.limit
            })
            .unwrap_or_else(|e| e.into_inner());
        if state.1 {
            return false;
        }
        state.0 = state.0.saturating_add(bytes);
        true
    }

    fn release(&self, bytes: u64) {
        let mut state = self.state();
        state.0 = state.0.saturating_sub(bytes);
        drop(state);
        self.freed.notify_all();
    }

    fn close(&self) {
        self.state().1 = true;
        self.freed.notify_all();
    }
}

/// A note that starts with this makes its reader panic.
#[cfg(test)]
const PANIC_IN_READER: &str = "panic in the reader of this note";

/// Releases the readers that wait for room, however the writer ends.
struct CloseOnDrop<'a>(&'a ReadBudget);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A reader that panics never hands on the bytes it holds, so the others would
/// wait for that room forever and the writer for them. Ends the waits instead;
/// the scope then passes the panic on.
struct CloseOnPanic<'a>(&'a ReadBudget);

impl Drop for CloseOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.close();
        }
    }
}

/// Reads and parses the notes at `read_indices` of `files` on several threads
/// and writes them in batches on this one, in the order they arrive.
///
/// At most a batch of text is with the writer, and as much again (or one larger
/// note) is read ahead of it, so that reading goes on while a batch is written.
#[allow(clippy::too_many_arguments)]
fn read_and_write_notes(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    files: &[TreeFile],
    read_indices: &[usize],
    unreadable_stats: &HashMap<String, (i64, i64)>,
    read_counter: &Arc<AtomicUsize>,
    stale: &dyn Fn() -> bool,
    failures: &mut FailureSummary,
    changed_files: &mut Vec<IndexedFile>,
    changed_count: &mut usize,
    pending_files: &mut Vec<IndexedFile>,
    processed_notes: &mut usize,
    base_processed: usize,
    total: usize,
    suppress_batches: bool,
    is_first_index: bool,
    bulk_resync_emitted: &mut bool,
    retry_paths: &mut Vec<String>,
    app: Option<&tauri::AppHandle>,
    vault_events: &str,
    job: Option<&crate::knowledge::jobs::JobContext>,
    last_progress: &mut Instant,
    last_batch_emit: &mut Instant,
    last_bulk_resync: &mut Instant,
    checkpoints: &mut CheckpointsOutsideLock,
) -> Result<(), String> {
    if read_indices.is_empty() {
        return Ok(());
    }
    let budget = ReadBudget::new(BATCH_MAX_BYTES as u64);
    let (tx, rx) = std_mpsc::sync_channel::<(u64, NoteWork)>(BATCH_MAX_NOTES);
    let next = AtomicUsize::new(0);
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    let workers = reader_count(cores, read_indices.len());
    std::thread::scope(|threads| -> Result<(), String> {
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let budget = &budget;
            let job_read = job.cloned();
            let read_counter = Arc::clone(read_counter);
            threads.spawn(move || {
                let _close = CloseOnPanic(budget);
                loop {
                    if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                        break;
                    }
                    let pos = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&file_idx) = read_indices.get(pos) else {
                        break;
                    };
                    let file = &files[file_idx];
                    let held = file.size_bytes.max(0) as u64;
                    if !budget.acquire(held) {
                        break;
                    }
                    read_counter.fetch_add(1, Ordering::SeqCst);
                    let path = file.path_buf();
                    let work = match std::fs::read(&path) {
                        Ok(bytes) => match String::from_utf8(bytes) {
                            Ok(content) => {
                                #[cfg(test)]
                                assert!(!content.starts_with(PANIC_IN_READER), "reader panic");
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
                                    was_unreadable: unreadable_stats.contains_key(&file.path),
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
                    if tx.send((held, work)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        // Both end the waits of the readers, also on an error or a panic.
        let _close = CloseOnDrop(&budget);
        let rx = rx;
        let mut batch: Vec<PreparedNote> = Vec::new();
        let mut batch_bytes = 0usize;
        let mut batch_started = Instant::now();
        loop {
            stop_if_stale(stale)?;
            if !batch.is_empty()
                && (batch.len() >= batch_max_notes()
                    || batch_bytes >= BATCH_MAX_BYTES
                    || batch_started.elapsed() >= Duration::from_millis(BATCH_MAX_MS))
            {
                batch_bytes = 0;
                batch_started = Instant::now();
                flush_note_batch(
                    conn,
                    scope,
                    root_key,
                    std::mem::take(&mut batch),
                    failures,
                    changed_files,
                    changed_count,
                    pending_files,
                    processed_notes,
                    base_processed,
                    total,
                    suppress_batches,
                    is_first_index,
                    bulk_resync_emitted,
                    retry_paths,
                    app,
                    vault_events,
                    job,
                    last_progress,
                    last_batch_emit,
                    last_bulk_resync,
                    checkpoints,
                )?;
            }
            let received = if batch.is_empty() {
                rx.recv().map_err(|_| ())
            } else {
                let remaining = Duration::from_millis(BATCH_MAX_MS)
                    .saturating_sub(batch_started.elapsed());
                rx.recv_timeout(remaining).map_err(|_| ())
            };
            if let Ok((held, _)) = &received {
                budget.release(*held);
            }
            match received.map(|(_, work)| work) {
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
                        record_unreadable_stat(conn, &scope.vault_id, &path, mtime_ns, size_bytes);
                    }
                }
                Err(()) => {
                    if batch.is_empty() {
                        break;
                    }
                    batch_bytes = 0;
                    batch_started = Instant::now();
                    flush_note_batch(
                        conn,
                        scope,
                        root_key,
                        std::mem::take(&mut batch),
                        failures,
                        changed_files,
                        changed_count,
                        pending_files,
                        processed_notes,
                        base_processed,
                        total,
                        suppress_batches,
                        is_first_index,
                        bulk_resync_emitted,
                        retry_paths,
                        app,
                        vault_events,
                        job,
                        last_progress,
                        last_batch_emit,
                        last_bulk_resync,
                        checkpoints,
                    )?;
                }
            }
        }
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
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
    is_first_index: bool,
    bulk_resync_emitted: &mut bool,
    retry_paths: &mut Vec<String>,
    app: Option<&tauri::AppHandle>,
    vault_events: &str,
    job: Option<&crate::knowledge::jobs::JobContext>,
    last_progress: &mut Instant,
    last_batch_emit: &mut Instant,
    last_bulk_resync: &mut Instant,
    checkpoints: &mut CheckpointsOutsideLock,
) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    if let Some(job) = job {
        job.check()?;
    }
    let batch_len = batch.len();
    let mut result = BatchWriteResult {
        changed: Vec::new(),
        retry: Vec::new(),
    };
    let mut batch = batch.into_iter().peekable();
    while batch.peek().is_some() {
        if let Some(job) = job {
            job.check()?;
        }
        let slice = {
            let _mutation = crate::knowledge::operations::lock_writable(conn)?;
            write_index_batch(conn, scope, root_key, batch.by_ref(), failures)?
        };
        checkpoints.run();
        result.changed.extend(slice.changed);
        result.retry.extend(slice.retry);
    }
    retry_paths.extend(result.retry);
    *changed_count += result.changed.len();
    *processed_notes += batch_len;
    let processed = (base_processed + *processed_notes).min(total);
    let now = Instant::now();
    for file in result.changed {
        if changed_files.len() < OUTCOME_DETAIL_CAP {
            changed_files.push(file.clone());
        }
        if app.is_some() && !suppress_batches {
            pending_files.push(file);
        }
    }
    if let Some(app_events) = app {
        if suppress_batches && is_first_index {
            if now.duration_since(*last_bulk_resync) >= Duration::from_secs(5) {
                crate::vault_tree::emit_tree_resync(
                    app_events,
                    Some(conn),
                    &scope.root,
                    root_key,
                    "bulk",
                );
                *last_bulk_resync = now;
                *bulk_resync_emitted = true;
            }
        } else if !suppress_batches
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
    if !file_is_definitely_missing(id) {
        return Ok(());
    }
    crate::knowledge::remove(conn, id)?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    crate::topics::mark(&tx, id);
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

/// Takes the places of unfinished moves out of a scan: nothing there is read,
/// added or removed until the move has ended.
fn leave_unsettled(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    scan: &mut TreeScan,
) {
    let places = crate::relocation::unsettled_places(conn, &scope.root);
    if places.is_empty() {
        return;
    }
    scan.files.retain(|file| !under_any_prefix(&file.path, &places));
    let rels: Vec<String> = places
        .iter()
        .filter_map(|place| crate::vault_tree::relative_slashes_from_key(root_key, place))
        .collect();
    scan.folders
        .retain(|folder| !rels.iter().any(|rel| crate::vault_tree::rel_under(folder, rel)));
    scan.failed_subtrees.extend(places);
}

/// Writes the folder rows of `folders` from the disk, by stat alone.
pub(crate) fn refresh_folder_rows(
    conn: &rusqlite::Connection,
    root: &Path,
    folders: &[String],
) -> Result<(), String> {
    let root_key = crate::vault_tree::vault_root_key(root);
    let mut scanned: Vec<String> = folders
        .iter()
        .map(|id| match spelled_on_disk(root, Path::new(id)) {
            Some(spelled) => crate::path_util::path_id(&spelled),
            None => id.clone(),
        })
        .collect();
    scanned.sort();
    scanned.dedup();
    let scan = scan_subtrees(root, &root_key, &scanned);
    let _mutation = crate::knowledge::operations::lock_writable(conn)?;
    update_subtree_folders(
        conn,
        &root_key,
        folders,
        &scan.folders,
        &scan.files,
        &scan.failed_subtrees,
    )?;
    Ok(())
}

/// The spelling `path` has on disk, when it differs from the one given only in
/// letter case: on a case-insensitive file system both name one file.
pub(crate) fn spelled_on_disk(root: &Path, path: &Path) -> Option<PathBuf> {
    let on_disk = std::fs::canonicalize(path).ok()?;
    let real_root = std::fs::canonicalize(root).ok()?;
    let real = crate::path_util::relative_to(&real_root, &on_disk)?;
    let given = crate::path_util::relative_to(root, path)?;
    // In the spelling rows are stored under.
    let spelled = || PathBuf::from(crate::path_util::path_id(&root.join(&real)));
    let (real_text, given_text) = (real.to_string_lossy(), given.to_string_lossy());
    (real_text != given_text && real_text.to_lowercase() == given_text.to_lowercase())
        .then(spelled)
}

/// Pairs each of `unseen` (rows the scan did not list although something is at
/// their path) with the scanned file whose path differs only in letter case.
/// On a case-sensitive file system nothing is at such a path.
fn case_twins(files: &[TreeFile], unseen: &[String]) -> Vec<(String, String)> {
    let mut wanted: HashMap<String, Vec<&String>> = HashMap::new();
    for id in unseen {
        wanted.entry(id.to_lowercase()).or_default().push(id);
    }
    let mut twins = Vec::new();
    for file in files {
        if wanted.is_empty() {
            break;
        }
        if let Some(olds) = wanted.remove(&file.path.to_lowercase()) {
            twins.extend(olds.into_iter().map(|old| (old.clone(), file.path.clone())));
        }
    }
    twins
}

/// Gives the rows of files renamed to another letter case their new spelling,
/// and says which they were.
fn respell_rows(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    files: &[TreeFile],
    unseen: &[String],
) -> Result<Vec<(String, String)>, String> {
    if unseen.is_empty() {
        return Ok(Vec::new());
    }
    let twins = case_twins(files, unseen);
    crate::knowledge::operations::in_slices(conn, twins.iter(), |(old, new)| {
        let parent = crate::vault_tree::note_parent_rel(&scope.root, new);
        crate::knowledge::respell_note(conn, &scope.vault_id, old, new, &parent)
    })?;
    Ok(twins)
}

fn scan_contains(files: &[TreeFile], id: &str) -> bool {
    files
        .binary_search_by(|file| file.path.as_str().cmp(id))
        .is_ok()
}

/// Pages of the purge passes: the ids, then the knowledge paths, after a
/// cursor inside one path range.
///
/// SQLite seeks on one lower bound only and steps over everything up to the
/// other, so the range start and the cursor are one bound: the later of the
/// two, with the cursor repeated as a filter (`+` keeps it from being chosen).
pub(crate) const NOTE_IDS_PAGE_SQL: &str = "SELECT id FROM notes
     WHERE id >= max(?1, ?3) AND id < ?2 AND +id > ?3
     ORDER BY id LIMIT 1000";
pub(crate) const NOTE_PATHS_PAGE_SQL: &str = "SELECT path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0
       AND path >= max(?2, ?4) AND path < ?3 AND +path > ?4
     ORDER BY path LIMIT 1000";

/// Deletes index rows for notes missing from disk, scoped to the active
/// vault and skipping anything below a failed/unreadable subtree.
fn purge_missing_notes(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    files: &[TreeFile],
    failed_subtrees: &[String],
) -> Result<Vec<(String, String)>, String> {
    // Rows given the spelling their file has now.
    let mut moved = Vec::new();
    let prefix = crate::vault_tree::vault_path_prefix(root_key);
    let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
    let mut last = String::new();
    loop {
        let ids: Vec<String> = {
            let mut stmt = conn
                .prepare(NOTE_IDS_PAGE_SQL)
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
        let (missing, present): (Vec<String>, Vec<String>) = ids
            .into_iter()
            .filter(|id| !under_any_prefix(id, failed_subtrees) && !scan_contains(files, id))
            .partition(|id| file_is_definitely_missing(id));
        moved.extend(respell_rows(conn, scope, files, &present)?);
        if missing.is_empty() {
            continue;
        }
        crate::knowledge::operations::in_slices(conn, missing, |id| {
            purge_missing_path(conn, &scope.vault_id, &id)
        })?;
    }

    // Knowledge rows can exist without a legacy `notes` counterpart.
    let mut last_path = String::new();
    loop {
        let paths: Vec<String> = {
            let mut stmt = conn
                .prepare(NOTE_PATHS_PAGE_SQL)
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
        let (missing, present): (Vec<String>, Vec<String>) = paths
            .into_iter()
            .filter(|path| {
                !under_any_prefix(path, failed_subtrees) && !scan_contains(files, path)
            })
            .partition(|path| file_is_definitely_missing(path));
        moved.extend(respell_rows(conn, scope, files, &present)?);
        if missing.is_empty() {
            continue;
        }
        crate::knowledge::operations::in_slices(conn, missing, |path| {
            if !file_is_definitely_missing(&path) {
                return Ok(());
            }
            crate::knowledge::remove(conn, &path)
        })?;
    }
    Ok(moved)
}

fn index_vault_with_conn_inner(
    vault_path: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    job: Option<&crate::knowledge::jobs::JobContext>,
    app: Option<&tauri::AppHandle>,
    // `Some(limit)` returns the note list for vaults of up to `limit` notes.
    full_list_limit: Option<usize>,
    stale: &dyn Fn() -> bool,
) -> Result<IndexOutcome, String> {
    let include_full_vault = full_list_limit.is_some();
    stop_if_stale(stale)?;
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
    let prefix = crate::vault_tree::vault_path_prefix(&root_key);
    let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
    // Persisted, so a first index cut off by closing the app is still known to
    // be unfinished at the next start.
    let is_first_index = crate::vault_tree::first_index_pending(conn, &scope.vault_id)
        || conn
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM notes WHERE id >= ?1 AND id < ?2)",
                rusqlite::params![prefix, prefix_upper],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
    if is_first_index {
        crate::vault_tree::set_first_index_state(conn, &scope.vault_id, "running")?;
        crate::knowledge::tag_pass::first_index_started(conn, &scope.vault_id)?;
        crate::knowledge::schema::mark_new_vault_edge_targets(conn, &scope.vault_id)?;
    }

    let vault_path_text = root.to_string_lossy().into_owned();
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "scanning", 0, 0, None);
    }
    // Whoever takes the mutation lock from here on may change what is listed.
    let calls = crate::knowledge::operations::lock_calls();
    let mut scan = scan_tree(&root, stale);
    #[cfg(test)]
    after_scan();
    stop_if_stale(stale)?;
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
            total_notes: existing_total as usize,
            truncated: false,
        });
        return Ok(IndexOutcome {
            root_failed: true,
            first_index: false,
            vault,
            added_or_changed: Vec::new(),
            removed_paths: Vec::new(),
            moved_paths: Vec::new(),
            added_folders: Vec::new(),
            removed_folders: Vec::new(),
            recounted: false,
            total_notes: existing_total as usize,
            total_folders: old_folders.len(),
            changed_count: 0,
            removed_count: 0,
            failed_count: 0,
            failed_paths: Vec::new(),
        });
    }

    leave_unsettled(conn, scope, &root_key, &mut scan);
    let total = scan.files.len();
    let failed_rel: Vec<String> = scan
        .failed_subtrees
        .iter()
        .filter_map(|abs| crate::vault_tree::relative_slashes_from_key(&root_key, abs))
        .filter(|rel| !rel.is_empty())
        .collect();
    // On a first index, write the folder tree (with scan-derived counts) right
    // away so the sidebar can render while note indexing continues.
    let mut early_folders_written = false;
    // Held to the end of the index, also when it fails.
    let topics_paused = is_first_index.then(|| crate::topics::pause_counting(conn));
    if is_first_index {
        let mut parent_counts: HashMap<String, i64> = HashMap::new();
        for file in &scan.files {
            let parent = file.parent_rel(&root_key);
            if !parent.is_empty() {
                *parent_counts.entry(parent).or_insert(0) += 1;
            }
        }
        if !scan.folders.is_empty() || !failed_rel.is_empty() || !old_folders.is_empty() {
            write_folder_tree(
                conn,
                &scope.vault_id,
                &root_key,
                &scan.folders,
                &parent_counts,
                &failed_rel,
                calls,
            )?;
            early_folders_written = true;
        }
    }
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

    let mut read_indices: Vec<usize> = Vec::new();
    let mut removed_paths: Vec<String> = Vec::new();
    let mut removed_count = 0usize;
    // Rows the scan did not list.
    let mut unseen: Vec<String> = Vec::new();
    // Unchanged notes whose stored folder is wrong: (id, folder).
    let mut misfiled: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT n.id, n.mtime_ns, n.size_bytes, n.parent_rel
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
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut file_idx = 0usize;
        for row in rows {
            let (id, mtime_ns, size_bytes, stored_parent) = row.map_err(|e| e.to_string())?;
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
                } else if !stat_changed {
                    let parent = file.parent_rel(&root_key);
                    if parent != stored_parent {
                        misfiled.push((id, parent));
                    }
                }
                file_idx += 1;
            } else if !under_any_prefix(&id, &scan.failed_subtrees) {
                unseen.push(id);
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

    // Only a row whose file is gone is removed. One whose file is there under
    // another letter case moves to it, before that file is read as a new note.
    let (gone, present): (Vec<String>, Vec<String>) = unseen
        .into_iter()
        .partition(|id| file_is_definitely_missing(id));
    removed_count += gone.len();
    removed_paths.extend(gone.into_iter().take(OUTCOME_DETAIL_CAP));
    stop_if_stale(stale)?;
    let mut moved_paths = respell_rows(conn, scope, &scan.files, &present)?;

    // Correct wrong folders in place; the content is unchanged and stays unread.
    for chunk in misfiled.chunks(MISFILED_CHUNK) {
        stop_if_stale(stale)?;
        let _mutation = crate::knowledge::operations::lock_writable(conn)?;
        let tx = db::begin_immediate(conn)?;
        for (id, parent) in chunk {
            tx.prepare_cached("UPDATE notes SET parent_rel=?2 WHERE id=?1")
                .and_then(|mut stmt| stmt.execute(rusqlite::params![id, parent]))
                .map_err(|e| e.to_string())?;
            db::set_knowledge_note_stat_in_tx(
                &tx,
                &scope.vault_id,
                id,
                None,
                None,
                Some(parent),
            )?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        db::note_graph_changed();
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
    let mut last_bulk_resync = Instant::now() - Duration::from_secs(10);
    let mut bulk_resync_emitted = false;
    let mut retry_paths: Vec<String> = Vec::new();
    let read_counter = CONTENT_READS.with(|counter| counter.borrow().clone());

    let _cache = db::BulkCache::new(conn)?;
    let mut checkpoints = CheckpointsOutsideLock::new(conn)?;
    read_and_write_notes(
        conn,
        scope,
        &root_key,
        &scan.files,
        &read_indices,
        &unreadable_stats,
        &read_counter,
        stale,
        &mut failures,
        &mut changed_files,
        &mut changed_count,
        &mut pending_files,
        &mut processed_notes,
        base_processed,
        total,
        suppress_batches,
        is_first_index,
        &mut bulk_resync_emitted,
        &mut retry_paths,
        app,
        &vault_path_text,
        job,
        &mut last_progress,
        &mut last_batch_emit,
        &mut last_bulk_resync,
        &mut checkpoints,
    )?;

    // Notes whose file stat changed before their batch committed were skipped;
    // re-read them now (bounded) and apply the newer content.
    let mut retry_round = 0usize;
    while !retry_paths.is_empty() && retry_round < 8 {
        retry_round += 1;
        retry_paths.sort();
        retry_paths.dedup();
        let pending_retry = std::mem::take(&mut retry_paths);
        let mut retry_notes: Vec<PreparedNote> = Vec::new();
        for path_str in pending_retry {
            let Ok(meta) = std::fs::metadata(Path::new(&path_str)) else {
                continue;
            };
            let (mtime_ns, size_bytes) = file_mtime_size(&meta);
            let file = TreeFile {
                path: path_str.clone(),
                mtime_ns,
                size_bytes,
            };
            read_counter.fetch_add(1, Ordering::SeqCst);
            let path = file.path_buf();
            match std::fs::read(&path) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(content) => {
                        let aliases = crate::watcher::extract_aliases(&content);
                        let targets = db::extract_applied_links(&content);
                        retry_notes.push(PreparedNote {
                            path_str: path_str.clone(),
                            title: file.title(),
                            aliases,
                            content,
                            mtime_ns,
                            size_bytes,
                            parent_rel: file.parent_rel(&root_key),
                            targets,
                            was_unreadable: unreadable_stats.contains_key(&path_str),
                        });
                    }
                    Err(error) => {
                        failures.record(path_str.clone(), format!("not valid UTF-8: {error}"));
                        record_unreadable_stat(
                            conn,
                            &scope.vault_id,
                            &path_str,
                            mtime_ns,
                            size_bytes,
                        );
                    }
                },
                Err(error) => {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        failures.record(path_str.clone(), format!("read failed: {error}"));
                    }
                }
            }
        }
        let mut batch: Vec<PreparedNote> = Vec::new();
        let mut batch_bytes = 0usize;
        for note in retry_notes {
            batch_bytes += note.content.len();
            batch.push(note);
            if batch.len() >= BATCH_MAX_NOTES || batch_bytes >= BATCH_MAX_BYTES {
                let taken = std::mem::take(&mut batch);
                batch_bytes = 0;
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
                    is_first_index,
                    &mut bulk_resync_emitted,
                    &mut retry_paths,
                    app,
                    &vault_path_text,
                    job,
                    &mut last_progress,
                    &mut last_batch_emit,
                    &mut last_bulk_resync,
                    &mut checkpoints,
                )?;
            }
        }
        if !batch.is_empty() {
            flush_note_batch(
                conn,
                scope,
                &root_key,
                batch,
                &mut failures,
                &mut changed_files,
                &mut changed_count,
                &mut pending_files,
                &mut processed_notes,
                base_processed,
                total,
                suppress_batches,
                is_first_index,
                &mut bulk_resync_emitted,
                &mut retry_paths,
                app,
                &vault_path_text,
                job,
                &mut last_progress,
                &mut last_batch_emit,
                &mut last_bulk_resync,
                &mut checkpoints,
            )?;
        }
    }
    drop(checkpoints);
    if !retry_paths.is_empty() {
        log::warn!(
            "index_vault: {} note(s) still changing after retries",
            retry_paths.len()
        );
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

    stop_if_stale(stale)?;

    // Phase 2: purge index rows for notes missing from disk (bounded, scoped
    // to this vault, never below an unreadable subtree).
    moved_paths.extend(purge_missing_notes(
        conn,
        scope,
        &root_key,
        &scan.files,
        &scan.failed_subtrees,
    )?);

    let new_folder_set: HashSet<String> = scan.folders.iter().cloned().collect();
    let mut effective_folder_set = new_folder_set.clone();
    if !failed_rel.is_empty() {
        for old in &old_folders {
            if failed_rel
                .iter()
                .any(|prefix| crate::vault_tree::rel_under(old, prefix))
            {
                effective_folder_set.insert(old.clone());
            }
        }
    }
    let mut parent_counts: HashMap<String, i64> = HashMap::new();
    for file in &scan.files {
        let parent = file.parent_rel(&root_key);
        if !parent.is_empty() {
            *parent_counts.entry(parent).or_insert(0) += 1;
        }
    }
    let need_rebuild_folders = removed_count > 0
        || !moved_paths.is_empty()
        || folder_tree_half_written(conn, &scope.vault_id)?
        || !misfiled.is_empty()
        || (!early_folders_written
            && (changed_count > 0
                || !failed_rel.is_empty()
                || old_folders != new_folder_set));
    if need_rebuild_folders {
        write_folder_tree(
            conn,
            &scope.vault_id,
            &root_key,
            &scan.folders,
            &parent_counts,
            &failed_rel,
            calls,
        )?;
    }
    let recounted = crate::vault_tree::recount_folders(conn, &root_key)?;
    let mut added_folders: Vec<String> = effective_folder_set
        .iter()
        .filter(|folder| !old_folders.contains(*folder))
        .cloned()
        .collect();
    added_folders.sort();
    let mut removed_folders: Vec<String> = old_folders
        .iter()
        .filter(|folder| !effective_folder_set.contains(*folder))
        .cloned()
        .collect();
    removed_folders.sort();
    drop_overtaken(&root_key, &mut changed_files, &mut added_folders, &mut removed_folders);

    if let Some(job) = job {
        job.check()?;
        job.progress(1.0)?;
    }
    if is_first_index {
        crate::knowledge::tag_pass::first_index_finished(conn, &scope.vault_id)?;
        crate::vault_tree::set_first_index_state(conn, &scope.vault_id, "done")?;
        drop(topics_paused);
        crate::topics::resume_counting(conn, &scope.vault_id, &scope.root);
        crate::resolver::first_index_completed(app);
    }
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "linking", total, total, None);
        emit_index_progress(app, &vault_path_text, "complete", total, total, None);
        // Corrected notes are in no change list: the sidebar reloads its pages.
        if !misfiled.is_empty()
            || (include_full_vault
                && !bulk_resync_emitted
                && changed_count.saturating_add(removed_count) > BATCH_MAX_NOTES)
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

    let vault = full_list_limit.map(|limit| {
        let truncated = scan.files.len() > limit;
        let mut results: Vec<IndexedFile> = if truncated {
            Vec::new()
        } else {
            scan.files
                .iter()
                .map(|file| file.indexed(&root_key))
                .collect()
        };
        results.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        IndexedVault {
            files: results,
            folders: if truncated { Vec::new() } else { scan.folders.clone() },
            vault_path: vault_path_text,
            total_notes: scan.files.len(),
            truncated,
        }
    });
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(IndexOutcome {
        vault,
        added_or_changed: changed_files,
        removed_paths,
        moved_paths,
        added_folders,
        removed_folders,
        recounted,
        total_notes: scan.files.len(),
        total_folders: scan.folders.len(),
        changed_count,
        removed_count,
        failed_count: failures.count,
        failed_paths: failures.paths,
        root_failed: false,
            first_index: is_first_index,
    })
}

fn subtree_note_ranges(root_key: &str, folder_ids: &[String]) -> Vec<(String, String)> {
    let sep = if root_key.contains('\\') { '\\' } else { '/' };
    let mut ranges = Vec::new();
    for id in folder_ids {
        let base = id.trim_end_matches(['/', '\\']);
        if base.is_empty() {
            continue;
        }
        let prefix = format!("{base}{sep}");
        let upper = crate::vault_tree::prefix_upper_bound(&prefix);
        if !ranges.iter().any(|(p, _)| p == &prefix) {
            ranges.push((prefix, upper));
        }
    }
    ranges
}

fn scan_subtrees(root: &Path, root_key: &str, folder_ids: &[String]) -> TreeScan {
    let mut folders: Vec<String> = Vec::new();
    let mut files: Vec<TreeFile> = Vec::new();
    let mut failed_subtrees: Vec<String> = Vec::new();
    for id in folder_ids {
        let raw_path = PathBuf::from(id);
        let folder_path = std::fs::canonicalize(&raw_path)
            .map(|path| PathBuf::from(normalized_abs(&path)))
            .unwrap_or(raw_path);
        let scan_id = normalized_abs(&folder_path);
        let Some(rel) = crate::vault_tree::relative_slashes_from_key(root_key, &scan_id) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        match std::fs::metadata(&folder_path) {
            Ok(meta) if meta.is_dir() => {
                folders.push(rel.clone());
                let mut folder_failed = false;
                for result in WalkDir::new(&folder_path)
                    .follow_links(false)
                    .into_iter()
                    .filter_entry(|e| e.depth() == 0 || !is_hidden_component(e.file_name()))
                {
                    let entry = match result {
                        Ok(entry) => entry,
                        Err(err) => {
                            folder_failed = true;
                            if let Some(path) = err.path() {
                                failed_subtrees.push(normalized_abs(path));
                            } else {
                                failed_subtrees.push(scan_id.clone());
                            }
                            continue;
                        }
                    };
                    if entry.depth() == 0 {
                        continue;
                    }
                    let path = entry.path();
                    let meta = match entry.metadata() {
                        Ok(meta) => meta,
                        Err(_) => {
                            folder_failed = true;
                            failed_subtrees.push(normalized_abs(path));
                            continue;
                        }
                    };
                    if meta.is_dir() {
                        if let Some(child_rel) = crate::vault_tree::relative_slashes(root, path) {
                            folders.push(child_rel);
                        }
                        continue;
                    }
                    if !meta.is_file() || !is_markdown(path) {
                        continue;
                    }
                    if path
                        .file_name()
                        .is_some_and(|name| is_hidden_component(name))
                    {
                        continue;
                    }
                    let (mtime_ns, size_bytes) = file_mtime_size(&meta);
                    files.push(TreeFile {
                        path: normalized_abs(path),
                        mtime_ns,
                        size_bytes,
                    });
                }
                if folder_failed || !folder_path.is_dir() {
                    failed_subtrees.push(scan_id.clone());
                }
            }
            Ok(_) => failed_subtrees.push(scan_id.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => failed_subtrees.push(scan_id.clone()),
        }
    }
    folders.sort();
    folders.dedup();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.dedup_by(|a, b| a.path == b.path);
    failed_subtrees.sort();
    failed_subtrees.dedup();
    TreeScan {
        folders,
        files,
        failed_subtrees,
        root_failed: false,
    }
}

fn purge_missing_subtree_notes(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    files: &[TreeFile],
    failed_subtrees: &[String],
    ranges: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    // Rows given the spelling their file has now.
    let mut moved = Vec::new();
    for (lower, upper) in ranges {
        let mut last = String::new();
        loop {
            let ids: Vec<String> = {
                let mut stmt = conn
                    .prepare(NOTE_IDS_PAGE_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(rusqlite::params![lower, upper, last], |r| {
                        r.get::<_, String>(0)
                    })
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?
            };
            if ids.is_empty() {
                break;
            }
            last = ids.last().cloned().unwrap_or_default();
            let (missing, present): (Vec<String>, Vec<String>) = ids
                .into_iter()
                .filter(|id| !under_any_prefix(id, failed_subtrees) && !scan_contains(files, id))
                .partition(|id| file_is_definitely_missing(id));
            moved.extend(respell_rows(conn, scope, files, &present)?);
            if missing.is_empty() {
                continue;
            }
            crate::knowledge::operations::in_slices(conn, missing, |id| {
                purge_missing_path(conn, &scope.vault_id, &id)
            })?;
        }
        let mut last_path = String::new();
        loop {
            let paths: Vec<String> = {
                let mut stmt = conn
                    .prepare(NOTE_PATHS_PAGE_SQL)
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(
                        rusqlite::params![scope.vault_id, lower, upper, last_path],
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
            let (missing, present): (Vec<String>, Vec<String>) = paths
                .into_iter()
                .filter(|path| {
                    !under_any_prefix(path, failed_subtrees) && !scan_contains(files, path)
                })
                .partition(|path| file_is_definitely_missing(path));
            moved.extend(respell_rows(conn, scope, files, &present)?);
            if missing.is_empty() {
                continue;
            }
            crate::knowledge::operations::in_slices(conn, missing, |path| {
                if !file_is_definitely_missing(&path) {
                    return Ok(());
                }
                crate::knowledge::remove(conn, &path)
            })?;
        }
    }
    Ok(moved)
}

#[cfg(test)]
thread_local! {
    /// What a test does while a pass holds a file list that is getting old.
    static AFTER_SCAN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

#[cfg(test)]
fn after_scan() {
    if let Some(change) = AFTER_SCAN.with(|slot| slot.borrow_mut().take()) {
        change();
    }
}

/// Takes out of what a pass reports the things that changed since it saw them;
/// their own change has told the app. A long list is not sent one by one.
fn drop_overtaken(
    root_key: &str,
    changed_files: &mut Vec<IndexedFile>,
    added_folders: &mut Vec<String>,
    removed_folders: &mut Vec<String>,
) {
    if changed_files.len() <= crate::vault_tree::BULK_RESYNC_THRESHOLD {
        changed_files.retain(|file| Path::new(&file.path).is_file());
    }
    added_folders.retain(|rel| crate::vault_tree::folder_is_there(root_key, rel));
    removed_folders.retain(|rel| !crate::vault_tree::folder_is_there(root_key, rel));
}

fn update_subtree_folders(
    conn: &rusqlite::Connection,
    root_key: &str,
    folder_ids: &[String],
    scan_folders: &[String],
    scan_files: &[TreeFile],
    failed_subtrees: &[String],
) -> Result<(Vec<String>, Vec<String>), String> {
    let old_rows: HashMap<String, (String, i64, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, direct_folder_count, direct_note_count
                 FROM vault_folders WHERE vault_root=?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![root_key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut out = HashMap::new();
        for row in rows {
            let (rel, dfc, dnc) = row.map_err(|e| e.to_string())?;
            let parent = crate::vault_tree::parent_rel_of(&rel);
            out.insert(rel, (parent, dfc.max(0), dnc.max(0)));
        }
        out
    };
    let failed_rel: Vec<String> = failed_subtrees
        .iter()
        .filter_map(|abs| crate::vault_tree::relative_slashes_from_key(root_key, abs))
        .filter(|rel| !rel.is_empty())
        .collect();
    let mut added_folders = Vec::new();
    let mut removed_folders = Vec::new();
    for id in folder_ids {
        let Some(rel) = crate::vault_tree::relative_slashes_from_key(root_key, id) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        let rel = rel.trim_matches('/').to_string();
        let child_prefix = format!("{rel}/");
        let child_upper = crate::vault_tree::prefix_upper_bound(&child_prefix);
        let old_under: HashSet<String> = old_rows
            .keys()
            .filter(|key| crate::vault_tree::rel_under(key, &rel))
            .cloned()
            .collect();
        let mut new_set: HashSet<String> = scan_folders
            .iter()
            .filter(|folder| crate::vault_tree::rel_under(folder, &rel))
            .cloned()
            .collect();
        let preserved: HashSet<String> = old_under
            .iter()
            .filter(|key| {
                failed_rel
                    .iter()
                    .any(|prefix| crate::vault_tree::rel_under(key, prefix))
            })
            .cloned()
            .collect();
        // The list is older than the lock: folders may have come and gone.
        new_set.retain(|key| crate::vault_tree::folder_is_there(root_key, key));
        new_set.extend(
            old_under
                .iter()
                .filter(|key| crate::vault_tree::folder_is_there(root_key, key))
                .cloned(),
        );
        for key in &preserved {
            new_set.insert(key.clone());
        }
        if new_set.is_empty() && old_under.is_empty() {
            continue;
        }
        // Add ancestors down to the affected folder.
        let existing: Vec<String> = new_set.iter().cloned().collect();
        for folder in existing {
            let mut current = crate::vault_tree::parent_rel_of(&folder);
            while !current.is_empty() && crate::vault_tree::rel_under(&current, &rel) {
                new_set.insert(current.clone());
                if current == rel {
                    break;
                }
                current = crate::vault_tree::parent_rel_of(&current);
            }
        }
        let mut note_counts: HashMap<String, i64> = HashMap::new();
        for file in scan_files {
            let parent = file.parent_rel(root_key);
            if !parent.is_empty() && crate::vault_tree::rel_under(&parent, &rel) {
                *note_counts.entry(parent).or_insert(0) += 1;
            }
        }
        for key in &preserved {
            if let Some((_, _, dnc)) = old_rows.get(key) {
                note_counts.insert(key.clone(), *dnc);
            }
        }
        let mut child_counts: HashMap<String, i64> = HashMap::new();
        for folder in &new_set {
            let parent = crate::vault_tree::parent_rel_of(folder);
            if !parent.is_empty() && parent != *folder {
                *child_counts.entry(parent).or_insert(0) += 1;
            }
        }
        for key in &preserved {
            if let Some((_, dfc, _)) = old_rows.get(key) {
                child_counts.insert(key.clone(), *dfc);
            }
        }
        let old_had_rel = old_under.contains(&rel);
        let new_has_rel = new_set.contains(&rel);
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM vault_folders
             WHERE vault_root=?1
               AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))",
            rusqlite::params![root_key, rel, child_prefix, child_upper],
        )
        .map_err(|e| e.to_string())?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO vault_folders(vault_root, rel_path, parent_rel, name, direct_folder_count, direct_note_count)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|e| e.to_string())?;
            for folder in &new_set {
                let parent = crate::vault_tree::parent_rel_of(folder);
                let name = crate::vault_tree::folder_name_of(folder);
                insert
                    .execute(rusqlite::params![
                        root_key,
                        folder,
                        parent,
                        name,
                        child_counts.get(folder).copied().unwrap_or(0),
                        note_counts.get(folder).copied().unwrap_or(0),
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        let parent = crate::vault_tree::parent_rel_of(&rel);
        if !parent.is_empty() && old_had_rel != new_has_rel {
            if new_has_rel {
                crate::vault_tree::ensure_folder_chain(conn, root_key, &parent)?;
                conn.execute(
                    "UPDATE vault_folders
                     SET direct_folder_count = direct_folder_count + 1
                     WHERE vault_root=?1 AND rel_path=?2",
                    rusqlite::params![root_key, parent],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE vault_folders
                     SET direct_folder_count = MAX(0, direct_folder_count - 1)
                     WHERE vault_root=?1 AND rel_path=?2",
                    rusqlite::params![root_key, parent],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        for folder in new_set.iter().chain(Some(&parent)) {
            crate::vault_tree::recount_folder(conn, root_key, folder)?;
        }
        for folder in &new_set {
            if !old_under.contains(folder) {
                added_folders.push(folder.clone());
            }
        }
        for folder in &old_under {
            if !new_set.contains(folder) {
                removed_folders.push(folder.clone());
            }
        }
    }
    added_folders.sort();
    added_folders.dedup();
    removed_folders.sort();
    removed_folders.dedup();
    Ok((added_folders, removed_folders))
}

/// Reconciles only the given folder subtrees (absolute paths) instead of the
/// whole vault. Used by the watcher for folder create/remove/rename events.
pub fn index_vault_subtrees(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
    folders: &[PathBuf],
) -> Result<IndexOutcome, String> {
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let scope = active_scope(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    let ids: Vec<String> = folders.iter().map(|p| normalized_abs(p)).collect();
    use tauri::Manager;
    let runtime = app_handle.state::<crate::knowledge::KnowledgeRuntime>();
    let stale = || !runtime.is_current(&scope);
    index_vault_subtrees_while(&resolved, &conn, &scope, &ids, job, Some(&app_handle), &stale)
}

pub(crate) fn index_vault_subtrees_with_conn(
    root: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    folder_ids: &[String],
    job: Option<&crate::knowledge::jobs::JobContext>,
    app: Option<&tauri::AppHandle>,
) -> Result<IndexOutcome, String> {
    index_vault_subtrees_while(root, conn, scope, folder_ids, job, app, &|| false)
}

/// Subtree index that ends between batches once `stale` says the vault is no
/// longer active.
fn index_vault_subtrees_while(
    root: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    folder_ids: &[String],
    job: Option<&crate::knowledge::jobs::JobContext>,
    app: Option<&tauri::AppHandle>,
    stale: &dyn Fn() -> bool,
) -> Result<IndexOutcome, String> {
    stop_if_stale(stale)?;
    let root_key = crate::vault_tree::vault_root_key(&scope.root);
    ensure_unreadable_table(conn)?;
    let unreadable_stats = load_unreadable_stats(conn, &scope.vault_id)?;
    // Keep outermost folders only.
    let mut sorted_ids: Vec<String> = folder_ids.to_vec();
    sorted_ids.sort_by_key(|id| id.len());
    let mut kept: Vec<String> = Vec::new();
    for id in sorted_ids {
        let Some(rel) = crate::vault_tree::relative_slashes_from_key(&root_key, &id) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        if kept.iter().any(|parent| {
            crate::vault_tree::relative_slashes_from_key(&root_key, parent)
                .is_some_and(|prel| crate::vault_tree::rel_under(&rel, &prel))
        }) {
            continue;
        }
        kept.push(id);
    }
    if kept.is_empty() {
        return Ok(IndexOutcome {
            vault: None,
            added_or_changed: Vec::new(),
            removed_paths: Vec::new(),
            moved_paths: Vec::new(),
            added_folders: Vec::new(),
            removed_folders: Vec::new(),
            recounted: false,
            total_notes: 0,
            total_folders: 0,
            changed_count: 0,
            removed_count: 0,
            failed_count: 0,
            failed_paths: Vec::new(),
            root_failed: false,
            first_index: false,
        });
    }
    // A folder renamed to another letter case is scanned as it is spelled on
    // disk, and its rows are looked for under both spellings.
    let mut scanned: Vec<String> = Vec::new();
    for id in kept.clone() {
        match spelled_on_disk(&scope.root, Path::new(&id)) {
            Some(spelled) => {
                let spelled = crate::path_util::path_id(&spelled);
                kept.push(spelled.clone());
                scanned.push(spelled);
            }
            None => scanned.push(id),
        }
    }
    scanned.sort();
    scanned.dedup();
    kept.sort();
    kept.dedup();
    let mut scan = scan_subtrees(root, &root_key, &scanned);
    #[cfg(test)]
    after_scan();
    leave_unsettled(conn, scope, &root_key, &mut scan);
    stop_if_stale(stale)?;
    // An unplugged drive makes every folder look deleted; never purge then.
    std::fs::read_dir(root).map_err(|e| format!("Vault folder is not readable: {e}"))?;
    let ranges = subtree_note_ranges(&root_key, &kept);
    let mut existing: HashMap<String, (i64, i64)> = HashMap::new();
    for (lower, upper) in &ranges {
        let mut stmt = conn
            .prepare(
                "SELECT n.id, n.mtime_ns, n.size_bytes
                 FROM notes n
                 JOIN knowledge_notes k ON k.path = n.id AND k.deleted=0 AND k.vault_id=?3
                 WHERE n.mtime_ns IS NOT NULL AND n.size_bytes IS NOT NULL
                   AND n.id >= ?1 AND n.id < ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                rusqlite::params![lower, upper, scope.vault_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
            existing.insert(id, (mtime_ns, size_bytes));
        }
    }
    let mut read_indices = Vec::new();
    let mut removed_paths = Vec::new();
    let mut removed_count = 0usize;
    for (idx, file) in scan.files.iter().enumerate() {
        let needs_read = match existing.get(&file.path) {
            Some(stat) => *stat != (file.mtime_ns, file.size_bytes),
            None => true,
        };
        if needs_read
            && unreadable_stats.get(&file.path)
                != Some(&(file.mtime_ns, file.size_bytes))
        {
            read_indices.push(idx);
        }
    }
    let (gone, present): (Vec<String>, Vec<String>) = existing
        .keys()
        .filter(|id| {
            !scan_contains(&scan.files, id) && !under_any_prefix(id, &scan.failed_subtrees)
        })
        .cloned()
        .partition(|id| file_is_definitely_missing(id));
    removed_count += gone.len();
    removed_paths.extend(gone.into_iter().take(OUTCOME_DETAIL_CAP));
    let mut moved_paths = respell_rows(conn, scope, &scan.files, &present)?;
    let suppress_batches = read_indices
        .len()
        .saturating_add(removed_count)
        > BATCH_MAX_NOTES;
    let mut failures = FailureSummary::new();
    let mut changed_files: Vec<IndexedFile> = Vec::new();
    let mut changed_count = 0usize;
    let mut pending_files: Vec<IndexedFile> = Vec::new();
    let mut processed_notes = 0usize;
    let mut last_progress = Instant::now();
    let mut last_batch_emit = Instant::now();
    let mut last_bulk_resync = Instant::now() - Duration::from_secs(10);
    let mut bulk_resync_emitted = false;
    let mut retry_paths: Vec<String> = Vec::new();
    let read_counter = CONTENT_READS.with(|counter| counter.borrow().clone());
    let total = scan.files.len();
    let vault_path_text = root.to_string_lossy().into_owned();
    let base_processed = total.saturating_sub(read_indices.len());
    let _cache = db::BulkCache::new(conn)?;
    let mut checkpoints = CheckpointsOutsideLock::new(conn)?;
    read_and_write_notes(
        conn,
        scope,
        &root_key,
        &scan.files,
        &read_indices,
        &unreadable_stats,
        &read_counter,
        stale,
        &mut failures,
        &mut changed_files,
        &mut changed_count,
        &mut pending_files,
        &mut processed_notes,
        base_processed,
        total,
        suppress_batches,
        false,
        &mut bulk_resync_emitted,
        &mut retry_paths,
        app,
        &vault_path_text,
        job,
        &mut last_progress,
        &mut last_batch_emit,
        &mut last_bulk_resync,
        &mut checkpoints,
    )?;
    stop_if_stale(stale)?;
    // Bounded retry for files that changed before commit.
    for _ in 0..8 {
        if retry_paths.is_empty() {
            break;
        }
        stop_if_stale(stale)?;
        retry_paths.sort();
        retry_paths.dedup();
        let pending_retry = std::mem::take(&mut retry_paths);
        let mut retry_notes = Vec::new();
        for path_str in pending_retry {
            let Ok(meta) = std::fs::metadata(Path::new(&path_str)) else {
                continue;
            };
            let (mtime_ns, size_bytes) = file_mtime_size(&meta);
            let file = TreeFile {
                path: path_str.clone(),
                mtime_ns,
                size_bytes,
            };
            read_counter.fetch_add(1, Ordering::SeqCst);
            let Ok(bytes) = std::fs::read(file.path_buf()) else {
                continue;
            };
            let Ok(content) = String::from_utf8(bytes) else {
                failures.record(path_str.clone(), "not valid UTF-8".into());
                record_unreadable_stat(conn, &scope.vault_id, &path_str, mtime_ns, size_bytes);
                continue;
            };
            retry_notes.push(PreparedNote {
                path_str: path_str.clone(),
                title: file.title(),
                aliases: crate::watcher::extract_aliases(&content),
                targets: db::extract_applied_links(&content),
                content,
                mtime_ns,
                size_bytes,
                parent_rel: file.parent_rel(&root_key),
                was_unreadable: unreadable_stats.contains_key(&path_str),
            });
        }
        if retry_notes.is_empty() {
            break;
        }
        flush_note_batch(
            conn,
            scope,
            &root_key,
            retry_notes,
            &mut failures,
            &mut changed_files,
            &mut changed_count,
            &mut pending_files,
            &mut processed_notes,
            base_processed,
            total,
            suppress_batches,
            false,
            &mut bulk_resync_emitted,
            &mut retry_paths,
            app,
            &vault_path_text,
            job,
            &mut last_progress,
            &mut last_batch_emit,
            &mut last_bulk_resync,
            &mut checkpoints,
        )?;
    }
    drop(checkpoints);
    stop_if_stale(stale)?;
    moved_paths.extend(purge_missing_subtree_notes(
        conn,
        scope,
        &scan.files,
        &scan.failed_subtrees,
        &ranges,
    )?);
    let (mut added_folders, mut removed_folders) = {
        let _mutation = crate::knowledge::operations::lock_writable(conn)?;
        update_subtree_folders(
            conn,
            &root_key,
            &kept,
            &scan.folders,
            &scan.files,
            &scan.failed_subtrees,
        )?
    };
    drop_overtaken(&root_key, &mut changed_files, &mut added_folders, &mut removed_folders);
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(IndexOutcome {
        vault: None,
        added_or_changed: changed_files,
        removed_paths,
        moved_paths,
        added_folders,
        removed_folders,
        recounted: false,
        total_notes: scan.files.len(),
        total_folders: scan.folders.len(),
        changed_count,
        removed_count,
        failed_count: failures.count,
        failed_paths: failures.paths,
        root_failed: false,
            first_index: false,
    })
}

/// Times a whole-vault pass, so later root reads know it happened.
struct PassTimer {
    started: Instant,
    epoch: u64,
}

impl PassTimer {
    fn start(root: &Path) -> Self {
        Self {
            started: Instant::now(),
            epoch: crate::vault_tree::missed_changes_epoch(root),
        }
    }

    fn record(self, router: &crate::relocation::PathRouter, scope: &crate::knowledge::Scope) {
        router.record_pass(
            &crate::vault_tree::vault_root_key(&scope.root),
            crate::vault_tree::CompletedPass {
                generation: scope.generation.clone(),
                finished: std::time::SystemTime::now(),
                took: self.started.elapsed(),
                epoch: self.epoch,
            },
        );
    }
}

/// The active scope for `vault_path`. Indexing never activates a vault: a late
/// run for a vault the user has left must not bring it back.
fn active_scope(
    app_handle: &tauri::AppHandle,
    vault_path: &Path,
) -> Result<crate::knowledge::Scope, String> {
    use tauri::Manager;
    app_handle
        .state::<crate::knowledge::KnowledgeRuntime>()
        .scope_for(vault_path)
}

/// Stat-first incremental index of the active vault (opens the DB and skips
/// reading every unchanged file by matching `(mtime_ns, size_bytes)`). Stops
/// early when the vault is switched. Background callers do not build the full
/// note list.
pub fn index_vault_incremental(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexOutcome, String> {
    use tauri::Manager;
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let scope = active_scope(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    let runtime = app_handle.state::<crate::knowledge::KnowledgeRuntime>();
    let stale = || !runtime.is_current(&scope);
    let pass = PassTimer::start(&scope.root);
    let outcome =
        index_vault_with_conn_inner(&resolved, &conn, &scope, job, Some(&app_handle), None, &stale)?;
    if !outcome.root_failed {
        pass.record(&runtime.path_router, &scope);
    }
    Ok(outcome)
}

/// Public full-vault index returning note metadata + folder list, without the
/// lists for a vault above `MASSIVE_VAULT_NOTES`.
pub fn index_vault(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexedVault, String> {
    use tauri::Manager;
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let resolved_text = resolved.to_string_lossy().into_owned();
    let scope = active_scope(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    let runtime = app_handle.state::<crate::knowledge::KnowledgeRuntime>();
    let stale = || !runtime.is_current(&scope);
    let pass = PassTimer::start(&scope.root);
    let outcome = index_vault_with_conn_inner(
        &resolved,
        &conn,
        &scope,
        job,
        Some(&app_handle),
        Some(MASSIVE_VAULT_NOTES),
        &stale,
    )?;
    if !outcome.root_failed {
        pass.record(&runtime.path_router, &scope);
    }
    Ok(outcome.vault.unwrap_or(IndexedVault {
        files: Vec::new(),
        folders: Vec::new(),
        vault_path: resolved_text,
        total_notes: 0,
        truncated: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn scoped_vault(notes: usize) -> (tempfile::TempDir, std::path::PathBuf, crate::db::Database, crate::knowledge::Scope) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("Folder")).unwrap();
        for i in 0..notes {
            std::fs::write(root.join(format!("Folder/n{i}.md")), "# n").unwrap();
        }
        let database = crate::db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope { vault_id, root: root.clone(), generation: "g".into() };
        (dir, root, database, scope)
    }

    #[test]
    fn a_vault_above_the_list_limit_returns_no_list() {
        let (_dir, root, database, scope) = scoped_vault(3);
        let run = |limit| {
            index_vault_with_conn_inner(&root, &database.conn, &scope, None, None, Some(limit), &|| false)
                .unwrap()
                .vault
                .unwrap()
        };
        let above = run(2);
        assert!(above.truncated);
        assert!(above.files.is_empty() && above.folders.is_empty());
        assert_eq!(above.total_notes, 3);
        let within = run(3);
        assert!(!within.truncated);
        assert_eq!((within.files.len(), within.folders.len(), within.total_notes), (3, 1, 3));
    }

    /// Saves made while a first index of 5,000 files runs. Run with
    /// `--nocapture` to see the measured times.
    #[test]
    fn a_save_during_a_running_index_does_not_wait_for_it() {
        const NOTES: usize = 5_000;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for i in 0..NOTES {
            let folder = root.join(format!("f{}", i % 50));
            std::fs::create_dir_all(&folder).unwrap();
            let text = format!(
                "# Note {i}\n\n## Part\n\nLinks [[n{}]] and [[n{}]].\n\n#tag{} {}\n",
                (i + 1) % NOTES,
                (i + 7) % NOTES,
                i % 20,
                "words that fill a paragraph of the note. ".repeat(20),
            );
            std::fs::write(folder.join(format!("n{i}.md")), text).unwrap();
        }
        // One index with saves beside it; the p50 and p95 of the saves.
        let attempt = || {
            let _ = std::fs::remove_file(root.join("saved.md"));
            let data = tempfile::tempdir().unwrap();
            let db_path = data.path().join("index.sqlite");
            let database = crate::db::Database::open(&db_path).unwrap();
            let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
            let scope = crate::knowledge::Scope {
                vault_id,
                root: root.clone(),
                generation: "g".into(),
            };
            let done = std::sync::atomic::AtomicBool::new(false);
            let mut times = Vec::new();
            std::thread::scope(|threads| {
                let index = threads.spawn(|| {
                    let index = crate::db::Database::open(&db_path).unwrap();
                    let started = Instant::now();
                    let result = index_vault_with_conn(&root, &index.conn, &scope, None);
                    done.store(true, std::sync::atomic::Ordering::SeqCst);
                    result.unwrap();
                    println!("indexed {NOTES} notes in {:?}", started.elapsed());
                });
                let path = root.join("saved.md");
                let id = crate::path_util::path_id(&path);
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    let content = format!("# Saved {}\n\nText.\n", times.len());
                    let started = Instant::now();
                    {
                        let _guard = crate::knowledge::operations::lock().unwrap();
                        std::fs::write(&path, &content).unwrap();
                        crate::knowledge::sync(&database.conn, &scope.vault_id, &id, &content).unwrap();
                        crate::db::upsert_note(&database.conn, &id, "saved", &id, &[]).unwrap();
                    }
                    times.push(started.elapsed());
                    std::thread::sleep(Duration::from_millis(20));
                }
                index.join().unwrap();
            });
            assert_eq!(note_count(&database), NOTES as i64 + 1);
            times.sort();
            let at = |percent: usize| times[(times.len() - 1) * percent / 100];
            println!(
                "{} saves during the index: p50 {:?}, p95 {:?}, max {:?}",
                times.len(),
                at(50),
                at(95),
                at(100),
            );
            (at(50), at(95))
        };
        // Other tests of this process take the same lock and the processor, so
        // the limits are wide and the best of three indexes counts. Saves that
        // wait for the index are slow in every one.
        let within = |(p50, p95): (Duration, Duration)| {
            p50 < Duration::from_millis(100) && p95 < Duration::from_millis(500)
        };
        let mut tries = Vec::new();
        while tries.len() < 3 && !tries.last().is_some_and(|last| within(*last)) {
            tries.push(attempt());
        }
        assert!(
            tries.last().is_some_and(|last| within(*last)),
            "(p50, p95) of every try: {tries:?}"
        );
    }

    /// Every row of the tables an index writes, with random ids replaced by
    /// what they name and without timestamps.
    fn index_dump(conn: &rusqlite::Connection) -> Vec<String> {
        let note = "(SELECT path FROM knowledge_notes WHERE id=";
        let block = "(SELECT n.path||'#'||b.ordinal||'#'||b.deleted FROM knowledge_blocks b
                      JOIN knowledge_notes n ON n.id=b.note_id WHERE b.id=";
        let queries = [
            "SELECT quote(id)||quote(title)||quote(path)||quote(mtime_ns)||quote(size_bytes)||quote(parent_rel) FROM notes".to_string(),
            "SELECT quote(path)||quote(title)||quote(hash)||quote(revision)||quote(deleted)||quote(mtime_ns)||quote(parent_rel) FROM knowledge_notes".to_string(),
            format!("SELECT quote({note}note_id))||quote(anchor)||quote(text)||quote(kind)||quote(heading_path)||quote(hash)||quote(ordinal)||quote(start_line)||quote(end_line)||quote(deleted)
                     ||quote(fts_rowid IN (SELECT rowid FROM knowledge_fts f WHERE f.block_id=b.id)) FROM knowledge_blocks b"),
            format!("SELECT quote({note}source))||quote({block}source_block))||quote(target_ref)||quote(target_anchor)||quote(start_line) FROM knowledge_edges"),
            format!("SELECT quote({note}source))||quote({block}source_block))||quote(target_ref)||quote(target_key) FROM knowledge_edge_targets"),
            format!("SELECT quote({block}block_id))||quote({note}note_id))||quote(title)||quote(text) FROM knowledge_fts"),
            format!("SELECT quote({note}note_id))||quote((SELECT text FROM knowledge_fts f WHERE f.rowid=m.fts_rowid AND f.note_id=m.note_id)) FROM knowledge_note_meta m"),
            "SELECT quote(source)||quote(target) FROM links".to_string(),
            "SELECT quote(note_id)||quote(tag_name) FROM tags".to_string(),
            "SELECT quote(note_id)||quote(alias) FROM aliases".to_string(),
            "SELECT quote(revision) FROM knowledge_vaults".to_string(),
            "SELECT quote(task)||quote(state)||quote(cursor) FROM maintenance_state WHERE task IN ('derived_revision','tag_generation')".to_string(),
        ];
        let mut out = Vec::new();
        for (table, sql) in queries.iter().enumerate() {
            let mut stmt = conn.prepare(sql).unwrap();
            let mut rows: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|row| format!("{table} {}", row.unwrap()))
                .collect();
            rows.sort();
            out.extend(rows);
        }
        out
    }

    #[test]
    fn an_index_writes_what_saving_each_note_writes_and_undoes_a_failed_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let files = [
            ("100%/a_b/Same.md", "---\naliases: [other]\ntags: [x]\n---\n# H\n\nSee [[Same]] and [[missing|m]]. #y\n"),
            ("Same.md", "[[100%/a_b/Same#H]] ^anchor\n\n```\n[[code]]\n```\n"),
            ("copy one.md", "twin [[Same]]"),
            ("copy two.md", "twin [[Same]]"),
            ("empty.md", ""),
            ("bad.md", "# Bad\n\n[[Same]] #z\n"),
        ];
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let open = || {
            let database = crate::db::Database::open(":memory:").unwrap();
            let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
            let scope = crate::knowledge::Scope {
                vault_id,
                root: root.clone(),
                generation: "g".into(),
            };
            (database, scope)
        };

        let (indexed, scope) = open();
        // Fails on the last statements of one note, after its other rows.
        indexed
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_bad BEFORE INSERT ON links
                 WHEN new.source LIKE '%bad.md' BEGIN SELECT RAISE(ABORT, 'no'); END",
            )
            .unwrap();
        let outcome = index_vault_with_conn(&root, &indexed.conn, &scope, None).unwrap();
        assert_eq!(outcome.failed_count, 1);

        let (saved, scope) = open();
        let root_key = crate::vault_tree::vault_root_key(&root);
        let mut paths: Vec<String> = files
            .iter()
            .filter(|(rel, _)| *rel != "bad.md")
            .map(|(rel, _)| {
                crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
            })
            .collect();
        paths.sort();
        for id in &paths {
            let content = std::fs::read_to_string(id).unwrap();
            let (mtime_ns, size_bytes) = file_mtime_size(&std::fs::metadata(id).unwrap());
            let file = TreeFile {
                path: id.clone(),
                mtime_ns,
                size_bytes,
            };
            let parent = file.parent_rel(&root_key);
            let aliases = crate::watcher::extract_aliases(&content);
            db::upsert_note_with_stat(
                &saved.conn,
                id,
                &file.title(),
                id,
                &aliases,
                Some(mtime_ns),
                Some(size_bytes),
                Some(&parent),
            )
            .unwrap();
            crate::knowledge::sync(&saved.conn, &scope.vault_id, id, &content).unwrap();
            db::set_knowledge_note_stat_in_tx(
                &saved.conn,
                &scope.vault_id,
                id,
                Some(mtime_ns),
                Some(size_bytes),
                Some(&parent),
            )
            .unwrap();
            db::sync_note_tags(&saved.conn, id, &content).unwrap();
            db::update_links_flat(&saved.conn, id, &db::extract_applied_links(&content)).unwrap();
        }
        assert_eq!(index_dump(&indexed.conn), index_dump(&saved.conn));
    }

    /// Writes `notes` small notes and opens a file database for them.
    fn wal_vault(
        notes: usize,
    ) -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf, std::path::PathBuf, crate::knowledge::Scope) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for i in 0..notes {
            let text = format!("# Note {i}\n\nLinks [[n{}]].\n\n#tag{}\n", i + 1, i % 20);
            std::fs::write(root.join(format!("n{i}.md")), text).unwrap();
        }
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("index.sqlite");
        let database = crate::db::Database::open(&db_path).unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "g".into(),
        };
        (dir, data, root, db_path, scope)
    }

    /// Indexes in batches of 4 and returns the largest write-ahead log seen,
    /// while `readers` threads keep overlapping read transactions open.
    fn largest_wal_during_short_batches(readers: usize) -> u64 {
        const NOTES: usize = 4_000;
        let (_dir, _data, root, db_path, scope) = wal_vault(NOTES);
        let wal = db_path.with_extension("sqlite-wal");
        let done = std::sync::atomic::AtomicBool::new(false);
        let running = || !done.load(std::sync::atomic::Ordering::SeqCst);
        let mut largest = 0;
        std::thread::scope(|threads| {
            let index = threads.spawn(|| {
                TEST_BATCH_NOTES.with(|n| n.set(4));
                let index = crate::db::Database::open(&db_path).unwrap();
                let result = index_vault_with_conn(&root, &index.conn, &scope, None);
                TEST_BATCH_NOTES.with(|n| n.set(BATCH_MAX_NOTES));
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                result.unwrap();
            });
            for reader in 0..readers {
                let (running, db_path) = (&running, &db_path);
                threads.spawn(move || {
                    let conn = rusqlite::Connection::open(db_path).unwrap();
                    conn.busy_timeout(Duration::from_secs(5)).unwrap();
                    std::thread::sleep(Duration::from_millis(15 * reader as u64));
                    while running() {
                        let tx = conn.unchecked_transaction().unwrap();
                        let _: i64 = tx
                            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
                            .unwrap();
                        std::thread::sleep(Duration::from_millis(30));
                        tx.commit().unwrap();
                    }
                });
            }
            while running() {
                largest = largest.max(std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0));
                std::thread::sleep(Duration::from_millis(2));
            }
            index.join().unwrap();
        });
        largest
    }

    const WAL_BOUND: u64 = 48 * 1024 * 1024;

    #[test]
    fn short_batches_do_not_let_the_write_ahead_log_grow() {
        let largest = largest_wal_during_short_batches(0);
        println!("largest WAL {} KiB", largest / 1024);
        assert!(largest < WAL_BOUND, "the WAL reached {} MiB", largest >> 20);
    }

    #[test]
    fn steady_readers_do_not_let_the_write_ahead_log_grow() {
        let largest = largest_wal_during_short_batches(2);
        println!("largest WAL with readers {} KiB", largest / 1024);
        assert!(largest < WAL_BOUND, "the WAL reached {} MiB", largest >> 20);
    }

    #[test]
    fn a_log_that_readers_hold_is_truncated_without_waiting_for_the_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prism.db");
        let database = crate::db::Database::open(&path).unwrap();
        let reader = crate::db::Database::open(&path).unwrap();
        let conn = &database.conn;
        let mut checkpoints = CheckpointsOutsideLock::new(conn).unwrap();
        let wal = checkpoints.wal.clone().unwrap();
        conn.execute_batch("CREATE TABLE filler(data BLOB)").unwrap();
        let read = reader.conn.unchecked_transaction().unwrap();
        let _: i64 = read
            .query_row("SELECT count(*) FROM filler", [], |r| r.get(0))
            .unwrap();
        conn.execute_batch("INSERT INTO filler VALUES(zeroblob(36000000));")
            .unwrap();
        checkpoints.run();
        // The next commit is appended: the reader keeps the log from starting over.
        conn.execute_batch("INSERT INTO filler VALUES(zeroblob(1000));")
            .unwrap();
        read.commit().unwrap();
        checkpoints.run();
        assert_eq!(std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0), 0);
    }

    fn automatic_checkpoint_pages(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_save_during_bulk_work_does_not_copy_the_bulk_log_into_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prism.db");
        let bulk = crate::db::Database::open(&path).unwrap();
        let checkpoints = CheckpointsOutsideLock::new(&bulk.conn).unwrap();
        // The app opens a connection for each command.
        let save = crate::db::Database::open(&path).unwrap();
        let pages = automatic_checkpoint_pages(&save.conn);
        assert!(pages >= 8000, "a commit checkpoints after {pages} pages");
        drop(checkpoints);
        // Other tests of this process may be doing bulk work right now.
        let deadline = Instant::now() + Duration::from_secs(60);
        while automatic_checkpoint_pages(&crate::db::Database::open(&path).unwrap().conn) != 1000 {
            assert!(Instant::now() < deadline, "automatic checkpoints stayed rare");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_large_log_that_starts_over_is_not_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let database = crate::db::Database::open(&dir.path().join("prism.db")).unwrap();
        let conn = &database.conn;
        let mut checkpoints = CheckpointsOutsideLock::new(conn).unwrap();
        let wal = checkpoints.wal.clone().unwrap();
        let length = || std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        conn.execute_batch(
            "CREATE TABLE filler(data BLOB); INSERT INTO filler VALUES(zeroblob(36000000));",
        )
        .unwrap();
        let written = length();
        assert!(written > WAL_TRUNCATE_ABOVE);
        checkpoints.checkpoint();
        // Truncating holds the write lock while it syncs, so saves wait. A log
        // that was copied whole is written over from its start instead.
        assert_eq!(length(), written);
        conn.execute_batch("INSERT INTO filler VALUES(zeroblob(1000));")
            .unwrap();
        checkpoints.checkpoint();
        assert_eq!(length(), written);
    }

    #[test]
    fn a_stopped_pass_restores_automatic_checkpoints() {
        let (_dir, _data, root, db_path, scope) = wal_vault(200);
        let database = crate::db::Database::open(&db_path).unwrap();
        TEST_BATCH_NOTES.with(|n| n.set(4));
        let checks = std::cell::Cell::new(0);
        let result = index_vault_with_conn_inner(
            &root,
            &database.conn,
            &scope,
            None,
            None,
            None,
            &|| {
                checks.set(checks.get() + 1);
                checks.get() > 100
            },
        );
        TEST_BATCH_NOTES.with(|n| n.set(BATCH_MAX_NOTES));
        assert!(result.unwrap_err().contains("VAULT_CHANGED"));
        let automatic: i64 = database
            .conn
            .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))
            .unwrap();
        assert_eq!(automatic, 1000);
    }

    fn note_count(database: &crate::db::Database) -> i64 {
        database
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_full_pass_moves_a_wrongly_filed_note_back_without_reading_it() {
        let (_dir, root, database, scope) = scoped_vault(2);
        let run = || index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        run();
        let placed = || -> Vec<String> {
            database
                .conn
                .prepare("SELECT parent_rel FROM notes ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let count = || -> i64 {
            database
                .conn
                .query_row(
                    "SELECT direct_note_count FROM vault_folders WHERE rel_path='Folder'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let writes = || -> i64 {
            database
                .conn
                .query_row("SELECT total_changes()", [], |r| r.get(0))
                .unwrap()
        };
        // What the old agent move left behind.
        database
            .conn
            .execute_batch(
                "UPDATE notes SET parent_rel='Gone' WHERE id LIKE '%n0.md';
                 UPDATE vault_folders SET direct_note_count=1;",
            )
            .unwrap();
        let healed = run();
        assert_eq!(placed(), ["Folder", "Folder"]);
        assert_eq!(count(), 2);
        assert_eq!(healed.changed_count, 0, "the file was read again");

        let before = writes();
        run();
        assert_eq!(writes(), before, "an unchanged pass wrote to the database");
    }

    #[test]
    fn a_first_read_of_many_files_gets_more_readers_than_two() {
        // (cores, files to read, threads)
        for (cores, files, threads) in [
            (1, 1_000, 2),
            (4, 1_000, 2),
            (8, 1_000, 5),
            (12, 1_000, 8),
            (64, 1_000, 8),
            (12, 3, 3),
            (12, 1, 1),
            (12, 0, 0),
        ] {
            assert_eq!(reader_count(cores, files), threads, "{cores} cores, {files} files");
        }
    }

    #[test]
    fn readers_wait_while_the_notes_read_ahead_reach_the_budget() {
        let budget = ReadBudget::new(100);
        // A note above the limit goes through when nothing else is held.
        assert!(budget.acquire(500));
        std::thread::scope(|threads| {
            let waiting = threads.spawn(|| budget.acquire(1));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiting.is_finished());
            budget.release(500);
            assert!(waiting.join().unwrap());
            let stopped = threads.spawn(|| budget.acquire(100));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!stopped.is_finished());
            drop(CloseOnDrop(&budget));
            assert!(!stopped.join().unwrap());
        });
    }

    #[test]
    fn a_panicking_reader_ends_the_pass_instead_of_hanging_it() {
        let (_dir, root, database, scope) = scoped_vault(1);
        // Two of these do not fit the budget together, so the bytes a reader
        // never gives back keep the others waiting.
        let filler = "x\n".repeat(BATCH_MAX_BYTES * 5 / 16);
        std::fs::write(root.join("a.md"), format!("{PANIC_IN_READER}\n{filler}")).unwrap();
        for i in 0..3 {
            std::fs::write(root.join(format!("b{i}.md")), &filler).unwrap();
        }
        let pass = std::thread::spawn(move || {
            index_vault_with_conn(&root, &database.conn, &scope, None).map(|_| ())
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while !pass.is_finished() {
            assert!(Instant::now() < deadline, "the pass is still waiting");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(pass.join().is_err(), "the panic did not reach the caller");
    }

    #[test]
    fn every_note_is_read_once_by_many_readers_and_failures_are_recorded() {
        const NOTES: usize = 600;
        const BROKEN: usize = 7;
        let (_dir, root, database, scope) = scoped_vault(1);
        let folder = root.join("Many");
        std::fs::create_dir(&folder).unwrap();
        for i in 0..NOTES {
            std::fs::write(folder.join(format!("m{i}.md")), format!("# Note {i}\n")).unwrap();
        }
        for i in 0..BROKEN {
            std::fs::write(folder.join(format!("bad{i}.md")), [0xff, 0xfe, 0x00]).unwrap();
        }
        let conn = &database.conn;
        reset_content_read_count();
        let outcome = index_vault_with_conn(&root, conn, &scope, None).unwrap();
        assert_eq!(content_read_count(), NOTES + BROKEN + 1);
        assert_eq!(outcome.changed_count, NOTES + 1);
        assert_eq!(outcome.failed_count, BROKEN);
        let count = |sql: &str| -> usize { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM notes"), NOTES + 1);
        assert_eq!(count("SELECT count(*) FROM index_unreadable_files"), BROKEN);

        // The same for a folder that appears in a vault already indexed.
        let copied = root.join("Copied");
        std::fs::create_dir(&copied).unwrap();
        for i in 0..NOTES {
            std::fs::write(copied.join(format!("c{i}.md")), format!("# Copy {i}\n")).unwrap();
        }
        std::fs::write(copied.join("bad.md"), [0xff, 0xfe, 0x00]).unwrap();
        reset_content_read_count();
        let outcome = index_vault_subtrees_with_conn(
            &root,
            conn,
            &scope,
            &[crate::path_util::path_id(&copied)],
            None,
            None,
        )
        .unwrap();
        assert_eq!(content_read_count(), NOTES + 1);
        assert_eq!(outcome.changed_count, NOTES);
        assert_eq!(outcome.failed_count, 1);
        assert_eq!(count("SELECT count(*) FROM notes"), 2 * NOTES + 1);
    }

    #[test]
    fn a_folder_tree_left_half_written_is_written_again() {
        let (_dir, _root, database, scope) = scoped_vault(2);
        let run = || index_vault_with_conn(&_root, &database.conn, &scope, None).unwrap();
        run();
        let text = |sql: &str| -> i64 { database.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        // What a pass stopped between two slices leaves behind.
        database
            .conn
            .execute_batch("UPDATE vault_folders SET direct_note_count=9;")
            .unwrap();
        database
            .conn
            .execute(
                "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
                 VALUES(?1,'folder_tree','writing',NULL,unixepoch())",
                [&scope.vault_id],
            )
            .unwrap();
        run();
        assert_eq!(
            text("SELECT direct_note_count FROM vault_folders WHERE rel_path='Folder'"),
            2
        );
        assert_eq!(
            text("SELECT count(*) FROM maintenance_state WHERE task='folder_tree'"),
            0
        );
    }

    #[test]
    fn an_interrupted_first_index_stays_pending_until_one_completes() {
        let (_dir, root, database, scope) = scoped_vault(3);
        let pending = || crate::vault_tree::first_index_pending(&database.conn, &scope.vault_id);
        let run = |stale: &dyn Fn() -> bool| {
            index_vault_with_conn_inner(&root, &database.conn, &scope, None, None, None, stale)
        };
        // Closed after the scan, before any note was written.
        let calls = std::cell::Cell::new(0);
        assert!(run(&|| {
            calls.set(calls.get() + 1);
            calls.get() > 2
        })
        .is_err());
        assert!(pending());
        run(&|| false).unwrap();
        assert!(!pending());
        assert_eq!(note_count(&database), 3);
    }

    #[test]
    fn the_link_map_is_started_once_a_first_index_completes() {
        let (_dir, root, database, scope) = scoped_vault(3);
        let started = || crate::resolver::FIRST_INDEXES_LINKED.with(std::cell::Cell::get);
        let run = |stale: &dyn Fn() -> bool| {
            index_vault_with_conn_inner(&root, &database.conn, &scope, None, None, None, stale)
        };
        // Cancelled after the scan.
        let calls = std::cell::Cell::new(0);
        assert!(run(&|| {
            calls.set(calls.get() + 1);
            calls.get() > 2
        })
        .is_err());
        assert_eq!(started(), 0);
        run(&|| false).unwrap();
        assert_eq!(started(), 1);
        run(&|| false).unwrap();
        assert_eq!(started(), 1);
    }

    #[test]
    fn a_vault_indexed_by_an_older_build_counts_as_complete() {
        let (_dir, root, database, scope) = scoped_vault(2);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        database.conn.execute("DELETE FROM maintenance_state", []).unwrap();
        assert!(!crate::vault_tree::first_index_pending(&database.conn, &scope.vault_id));
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert!(!outcome.first_index);
    }

    #[test]
    fn a_subtree_index_of_a_vault_left_behind_stops() {
        let (_dir, root, database, scope) = scoped_vault(3);
        let folders = [normalized_abs(&root.join("Folder"))];
        let error = index_vault_subtrees_while(&root, &database.conn, &scope, &folders, None, None, &|| true)
            .unwrap_err();
        assert!(error.starts_with("VAULT_CHANGED:"), "{error}");
        assert_eq!(note_count(&database), 0);
    }

    #[test]
    fn a_stale_index_stops_without_writing_notes() {
        let (_dir, root, database, scope) = scoped_vault(3);
        let error = index_vault_with_conn_inner(&root, &database.conn, &scope, None, None, None, &|| true)
            .unwrap_err();
        assert!(error.starts_with("VAULT_CHANGED:"), "{error}");
        let rows: i64 = database
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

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
    fn purge_checks_disk_before_removing_a_note_created_during_index() {
        let (_dir, root, database, scope) = setup_vault(&[("A.md", "# A")]);
        let conn = &database.conn;
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let root_key = crate::vault_tree::vault_root_key(&root);
        // A note created after the scan snapshot was taken.
        std::fs::write(root.join("New.md"), "# New").unwrap();
        let new_id = crate::path_util::path_id(&root.join("New.md"));
        crate::knowledge::sync(conn, &scope.vault_id, &new_id, "# New").unwrap();
        db::upsert_note_with_stat(conn, &new_id, "New", &new_id, &[], Some(1), Some(5), Some(""))
            .unwrap();
        let a_id = crate::path_util::path_id(&root.join("A.md"));
        let stale_scan = vec![TreeFile {
            path: a_id,
            mtime_ns: 0,
            size_bytes: 0,
        }];
        purge_missing_notes(conn, &scope, &root_key, &stale_scan, &[]).unwrap();
        let kept: i64 = conn
            .query_row("SELECT count(*) FROM notes WHERE id=?1", [&new_id], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "a file that exists now must never be purged");
    }

    #[test]
    fn stale_prepared_content_is_skipped_when_file_changed_before_commit() {
        let (_dir, root, database, scope) = setup_vault(&[("Note.md", "# New content")]);
        let conn = &database.conn;
        let path = crate::path_util::path_id(&root.join("Note.md"));
        let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(&root.join("Note.md"));
        let stale = PreparedNote {
            path_str: path.clone(),
            title: "Note".into(),
            aliases: Vec::new(),
            content: "# Old content".into(),
            mtime_ns: mtime_ns.unwrap_or(0).saturating_sub(1_000_000_000),
            size_bytes: size_bytes.unwrap_or(0).saturating_add(99),
            parent_rel: String::new(),
            targets: Vec::new(),
            was_unreadable: false,
        };
        let root_key = crate::vault_tree::vault_root_key(&root);
        let mut failures = FailureSummary::new();
        let result =
            write_index_batch(conn, &scope, &root_key, vec![stale], &mut failures).unwrap();
        assert!(result.changed.is_empty(), "stale prepared note must not be applied");
        assert_eq!(result.retry, vec![path.clone()]);
        let count: i64 = conn
            .query_row("SELECT count(*) FROM notes WHERE id=?1", [&path], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "stale note must not create an index row");
    }

    #[cfg(unix)]
    #[test]
    fn failed_subtree_still_writes_readable_folder_rows_on_first_index() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root, database, scope) = setup_vault(&[
            ("Readable/Note.md", "# Note"),
            ("Locked/Secret.md", "# Secret"),
        ]);
        let locked = root.join("Locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root_key = crate::vault_tree::vault_root_key(&root);
        let snapshot = crate::vault_tree::snapshot_from_db(
            &database.conn,
            &root,
            &root_key,
            &crate::relocation::PathRouter::default(),
            "",
            0,
            10,
        )
        .unwrap();
        assert!(
            snapshot
                .folders
                .iter()
                .any(|folder| folder.relative_path == "Readable"),
            "readable folders must be visible even when another folder fails: {:?}",
            snapshot.folders
        );
    }

    #[test]
    fn subtree_reconcile_scans_and_purges_only_that_folder() {
        let (_dir, root, database, scope) = setup_vault(&[
            ("FolderA/A.md", "# A"),
            ("FolderB/B.md", "# B"),
        ]);
        let conn = &database.conn;
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        std::fs::write(root.join("FolderA/New.md"), "# New").unwrap();
        std::fs::remove_file(root.join("FolderB/B.md")).unwrap();
        std::fs::write(root.join("FolderB/OutsideNew.md"), "# Outside").unwrap();
        let folder_a = crate::path_util::path_id(&root.join("FolderA"));
        reset_content_read_count();
        let outcome = index_vault_subtrees_with_conn(
            &root,
            conn,
            &scope,
            &[folder_a],
            None,
            None,
        )
        .unwrap();
        assert_eq!(content_read_count(), 1, "only FolderA's new file is read");
        let new_ok: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE title='New'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_ok, 1);
        let b_kept: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE title='B'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_kept, 1, "folder B notes must not be purged by a folder A event");
        let outside: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE title='OutsideNew'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outside, 0, "folder B file must not be indexed by a folder A event");
        assert_eq!(outcome.changed_count, 1);
    }

    #[test]
    fn index_error_unblocks_reader_threads_without_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for i in 0..600 {
            std::fs::write(root.join(format!("N{i:04}.md")), format!("# N{i:04}")).unwrap();
        }
        let db_path = dir.path().join("deadlock.db");
        let database = db::Database::open(&db_path).unwrap();
        ensure_unreadable_table(&database.conn).unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        database
            .conn
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let blocker = rusqlite::Connection::open(&db_path).unwrap();
        blocker
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let start = Instant::now();
        let result = index_vault_with_conn(&root, &database.conn, &scope, None);
        let elapsed = start.elapsed();
        blocker.execute_batch("ROLLBACK").unwrap();
        assert!(result.is_err(), "locked database should fail the index run");
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "error path must not hang on blocked reader threads ({elapsed:?})"
        );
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

    #[test]
    fn reindexing_and_purging_keep_resolved_edges_right() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("A.md"), "[[B]] [[C]]").unwrap();
        std::fs::write(root.join("B.md"), "[[A]]").unwrap();
        std::fs::write(root.join("C.md"), "end").unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id: vault_id.clone(),
            root: root.clone(),
            generation: "g".into(),
        };
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let before = crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        assert_eq!(before.0.len(), 3);

        // Same content, newer file time: the rows must survive as they are.
        let a = std::fs::File::options()
            .write(true)
            .open(root.join("A.md"))
            .unwrap();
        a.set_modified(std::time::SystemTime::now() + Duration::from_secs(30))
            .unwrap();
        drop(a);
        let outcome = index_vault_with_conn(&root, conn, &scope, None).unwrap();
        assert_eq!(outcome.added_or_changed.len(), 1);
        assert!(crate::resolver::resolved_edges_current(conn, &vault_id));
        assert_eq!(
            crate::resolver::resolved_edges_for_vault(conn, &root).unwrap(),
            before.0
        );

        std::fs::remove_file(root.join("C.md")).unwrap();
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let (edges, degrees) = crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        // The link to the deleted note now points at a missing target.
        assert!(edges.iter().any(|(_, target)| target == "C"), "{edges:?}");
        assert_eq!(degrees.len(), 3);
    }

    /// Every live row, as (path relative to the vault, note id).
    fn live_rows(database: &db::Database, root: &Path) -> Vec<(String, String)> {
        let root_key = crate::vault_tree::vault_root_key(root);
        let mut stmt = database
            .conn
            .prepare("SELECT path,id FROM knowledge_notes WHERE deleted=0 ORDER BY path")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .map(|row| {
                let (path, id) = row.unwrap();
                let rel = crate::vault_tree::relative_slashes_from_key(&root_key, &path).unwrap();
                (rel, id)
            })
            .collect()
    }

    fn legacy_rows(database: &db::Database) -> i64 {
        database
            .conn
            .query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_case_renamed_note_keeps_its_row() {
        let (_dir, root, database, scope) =
            setup_vault(&[("Folder/AAA note.md", "body @tagged"), ("Other.md", "# Other")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let before = live_rows(&database, &root);
        let old_id = crate::path_util::path_id(&root.join("Folder").join("AAA note.md"));
        // What the note carries: a tag, history and an embedding.
        for sql in [
            "INSERT OR IGNORE INTO tags(note_id,tag_name) VALUES(?1,'tagged')",
            "INSERT INTO note_history_base(note_path,original_content) VALUES(?1,'earlier')",
            "INSERT INTO embeddings(note_id,vector,updated_at) VALUES(?1,x'00',1)",
        ] {
            database.conn.execute(sql, [&old_id]).unwrap();
        }
        std::fs::rename(root.join("Folder/AAA note.md"), root.join("Folder/aaa note.md")).unwrap();

        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();

        let after = live_rows(&database, &root);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0].0, "Folder/aaa note.md");
        assert_eq!(after[0].1, before[0].1, "the note kept its id");
        assert_eq!(legacy_rows(&database), 2);
        let new_id = crate::path_util::path_id(&root.join("Folder").join("aaa note.md"));
        for sql in [
            "SELECT count(*) FROM notes WHERE id=?1 AND title='aaa note'",
            "SELECT count(*) FROM tags WHERE note_id=?1 AND ltrim(tag_name,'@# ')='tagged'",
            "SELECT count(*) FROM note_history_base WHERE note_path=?1",
            "SELECT count(*) FROM embeddings WHERE note_id=?1",
        ] {
            let found: i64 = database
                .conn
                .query_row(sql, [&new_id], |r| r.get(0))
                .unwrap();
            assert_eq!(found, 1, "{sql}");
        }
        assert_eq!(outcome.moved_paths.len(), 1);
        assert_eq!(outcome.moved_paths[0].1, new_id);
        assert_eq!(outcome.removed_count, 0);
        assert!(outcome.removed_paths.is_empty(), "{:?}", outcome.removed_paths);
    }

    #[cfg(windows)]
    #[test]
    fn a_case_renamed_folder_keeps_its_rows() {
        let (_dir, root, database, scope) =
            setup_vault(&[("Area/One.md", "# One"), ("Area/Two.md", "# Two")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let before = live_rows(&database, &root);
        std::fs::rename(root.join("Area"), root.join("AREA")).unwrap();

        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();

        let after = live_rows(&database, &root);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0].0, "AREA/One.md");
        assert_eq!(after[0].1, before[0].1);
        assert_eq!(after[1].1, before[1].1);
        assert_eq!(legacy_rows(&database), 2);
        assert!(outcome.removed_paths.is_empty(), "{:?}", outcome.removed_paths);
        assert_eq!(outcome.added_folders, vec!["AREA".to_string()]);
        assert_eq!(outcome.removed_folders, vec!["Area".to_string()]);
    }

    /// The reconcile of one folder, as run when a mask on it ends.
    #[cfg(windows)]
    #[test]
    fn a_folder_reconcile_under_the_old_case_leaves_one_row_each() {
        let (_dir, root, database, scope) =
            setup_vault(&[("Area/One.md", "# One"), ("Area/Two.md", "# Two")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let before = live_rows(&database, &root);
        std::fs::rename(root.join("Area"), root.join("AREA")).unwrap();
        std::fs::rename(root.join("AREA/One.md"), root.join("AREA/one.md")).unwrap();

        let old = crate::path_util::path_id(&root.join("Area"));
        let outcome = index_vault_subtrees_while(
            &root,
            &database.conn,
            &scope,
            &[old],
            None,
            None,
            &|| false,
        )
        .unwrap();

        let after = live_rows(&database, &root);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0].0, "AREA/Two.md");
        assert_eq!(after[1].0, "AREA/one.md");
        assert_eq!(after[1].1, before[0].1);
        assert_eq!(legacy_rows(&database), 2);
        assert!(outcome.removed_paths.is_empty(), "{:?}", outcome.removed_paths);
    }

    /// What an older Prism left behind: a row under the old spelling and one
    /// under the new, for one file.
    #[cfg(windows)]
    #[test]
    fn duplicate_rows_of_one_file_are_healed_by_the_next_rescan() {
        let (_dir, root, database, scope) = setup_vault(&[("AAA note.md", "#tagged body")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        std::fs::rename(root.join("AAA note.md"), root.join("aaa note.md")).unwrap();
        let new_id = crate::path_util::path_id(&root.join("aaa note.md"));
        db::upsert_note_with_stat(
            &database.conn,
            &new_id,
            "aaa note",
            &new_id,
            &[],
            None,
            None,
            Some(""),
        )
        .unwrap();
        crate::knowledge::sync(&database.conn, &scope.vault_id, &new_id, "#tagged body").unwrap();
        assert_eq!(live_rows(&database, &root).len(), 2);

        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();

        let after = live_rows(&database, &root);
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!(after[0].0, "aaa note.md");
        assert_eq!(legacy_rows(&database), 1);
        assert!(outcome.removed_paths.is_empty(), "{:?}", outcome.removed_paths);
    }

    #[cfg(not(windows))]
    #[test]
    fn two_files_that_differ_in_case_are_two_notes() {
        let (_dir, root, database, scope) =
            setup_vault(&[("AAA note.md", "one"), ("aaa note.md", "two")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(live_rows(&database, &root).len(), 2);
        std::fs::remove_file(root.join("AAA note.md")).unwrap();
        let outcome = index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        assert_eq!(outcome.removed_paths.len(), 1);
        assert_eq!(live_rows(&database, &root).len(), 1);
    }

    #[test]
    fn a_held_mask_covers_its_own_place_and_ends_after_its_guard() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let note = root.join("Note.md");
        let folder = root.join("Area");
        let parent = hold_mask(&[folder.clone()]);
        let held = hold_mask(&[note.clone(), folder.join("Inner")]);
        assert!(is_self_write(&note));
        for other in ["Note.md2", "Note.mdx.md", "Note", "Area 2", "Area2/a.md"] {
            assert!(!is_self_write(&root.join(other)), "{other} is another place");
        }
        assert!(take_ended_masks(&root).is_empty(), "the job is still running");

        drop(held);
        assert!(is_self_write(&note), "late events of the last file operation");
        std::thread::sleep(Duration::from_millis(MASK_LINGER_MS + 400));
        assert!(!is_self_write(&note));
        // The inner folder is still below a masked one: it waits for that.
        assert_eq!(take_ended_masks(&root), vec![note.clone()]);
        drop(parent);
        std::thread::sleep(Duration::from_millis(MASK_LINGER_MS + 400));
        assert_eq!(
            take_ended_masks(&root),
            vec![folder.clone(), folder.join("Inner")]
        );
        assert!(take_ended_masks(&root).is_empty());
    }

    #[test]
    fn a_mask_held_by_a_job_that_panics_ends() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("Note.md");
        let path = note.clone();
        let job = std::thread::spawn(move || {
            let _mask = hold_mask(&[path]);
            panic!("the job failed");
        });
        assert!(job.join().is_err());
        std::thread::sleep(Duration::from_millis(MASK_LINGER_MS + 400));
        assert!(!is_self_write(&note));
    }

    #[test]
    fn the_short_mask_of_a_save_is_looked_at_when_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        // A folder masked by itself hides its own event and nothing in it.
        suppress_self_write(&root.join("Area"), 50);
        suppress_self_write(&root.join("Note.md"), 50);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(take_ended_masks(&root), vec![root.join("Note.md")]);
    }

    /// The files of a folder that moved are compared by stat alone.
    #[test]
    fn the_reconcile_after_a_mask_reads_only_what_changed() {
        let (_dir, root, database, scope) =
            setup_vault(&[("Area/One.md", "# One"), ("Area/Two.md", "# Two")]);
        index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        std::fs::remove_file(root.join("Area/One.md")).unwrap();
        std::fs::write(root.join("Area/Three.md"), "# Three, from elsewhere").unwrap();
        reset_content_read_count();
        let folder = crate::path_util::path_id(&root.join("Area"));
        let outcome = index_vault_subtrees_while(
            &root,
            &database.conn,
            &scope,
            &[folder],
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert_eq!(content_read_count(), 1);
        assert_eq!(outcome.removed_paths.len(), 1);
        assert_eq!(outcome.changed_count, 1);
    }

    /// Folder rows as (folder, folders in it, notes in it), and what they
    /// have to be by the rows that are live.
    fn counts(conn: &rusqlite::Connection) -> (Vec<(String, i64, i64)>, Vec<(String, i64, i64)>) {
        let read = |sql: &str| {
            conn.prepare(sql)
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        (
            read(
                "SELECT rel_path, direct_folder_count, direct_note_count
                 FROM vault_folders ORDER BY rel_path",
            ),
            read(
                "SELECT f.rel_path,
                   (SELECT count(*) FROM vault_folders c WHERE c.parent_rel=f.rel_path),
                   (SELECT count(*) FROM notes n WHERE n.parent_rel=f.rel_path)
                 FROM vault_folders f ORDER BY f.rel_path",
            ),
        )
    }

    /// The app's own changes, made while a pass holds an older list.
    fn change_vault(root: &Path, database: &Path, scope: &crate::knowledge::Scope) {
        let database = crate::db::Database::open(database).unwrap();
        let conn = &database.conn;
        let _mutation = crate::knowledge::operations::lock().unwrap();
        let key = crate::vault_tree::vault_root_key(&scope.root);
        let at = |rel: &str| crate::path_util::path_id(&root.join(rel));
        let create = |rel: &str| {
            std::fs::write(root.join(rel), "new").unwrap();
            crate::knowledge::sync(conn, &scope.vault_id, &at(rel), "new").unwrap();
            let title = Path::new(rel).file_stem().unwrap().to_string_lossy().into_owned();
            crate::vault_tree::place_note(conn, root, &scope.vault_id, &at(rel), &title, &[]).unwrap();
        };
        let delete = |rel: &str| {
            std::fs::remove_file(root.join(rel)).unwrap();
            crate::knowledge::remove(conn, &at(rel)).unwrap();
            crate::vault_tree::drop_note(conn, root, &at(rel)).unwrap();
        };
        create("Kept/created.md");
        delete("Kept/two.md");
        std::fs::create_dir(root.join("Born")).unwrap();
        crate::vault_tree::ensure_folder_chain(conn, &key, "Born").unwrap();
        create("Born/first.md");
        delete("Doomed/gone.md");
        std::fs::remove_dir(root.join("Doomed")).unwrap();
        crate::vault_tree::remove_folder_rows(conn, &key, "Doomed").unwrap();
        std::fs::rename(root.join("Kept/Inner"), root.join("Moved")).unwrap();
        crate::vault_tree::move_folder_tree_rows(
            conn,
            &key,
            &at("Kept/Inner"),
            &at("Moved"),
            "Kept/Inner",
            "Moved",
        )
        .unwrap();
    }

    fn overlapped_pass(subtrees: bool) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for folder in ["Kept/Inner", "Doomed"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for note in ["Kept/one.md", "Kept/two.md", "Kept/Inner/in.md", "Doomed/gone.md"] {
            std::fs::write(root.join(note), "old").unwrap();
        }
        let file = root.join(".test.sqlite");
        let database = crate::db::Database::open(&file).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "g".into(),
        };
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        // Something for the pass to find, so that it writes the folder rows.
        std::fs::write(root.join("Kept/offline.md"), "added while closed").unwrap();

        let (inner_root, inner_scope) = (root.clone(), scope.clone());
        AFTER_SCAN.with(|slot| {
            *slot.borrow_mut() =
                Some(Box::new(move || change_vault(&inner_root, &file, &inner_scope)))
        });
        let outcome = if subtrees {
            let folders = ["Kept", "Doomed"]
                .map(|rel| crate::path_util::path_id(&root.join(rel)));
            index_vault_subtrees_with_conn(&root, conn, &scope, &folders, None, None).unwrap()
        } else {
            index_vault_with_conn(&root, conn, &scope, None).unwrap()
        };

        let (stored, live) = counts(conn);
        assert_eq!(stored, live, "subtrees: {subtrees}");
        let row = |rel: &str, folders, notes| (rel.to_string(), folders, notes);
        assert_eq!(
            stored,
            vec![row("Born", 0, 1), row("Kept", 0, 3), row("Moved", 0, 1)],
            "subtrees: {subtrees}"
        );
        for (note, rows) in [
            ("Kept/created.md", 1),
            ("Born/first.md", 1),
            ("Moved/in.md", 1),
            ("Kept/two.md", 0),
            ("Doomed/gone.md", 0),
            ("Kept/Inner/in.md", 0),
        ] {
            let id = crate::path_util::path_id(&root.join(note));
            for sql in [
                "SELECT count(*) FROM notes WHERE id=?1",
                "SELECT count(*) FROM knowledge_notes WHERE path=?1 AND deleted=0",
            ] {
                let found: i64 = conn.query_row(sql, [&id], |r| r.get(0)).unwrap();
                assert_eq!(found, rows, "{note} {sql} subtrees: {subtrees}");
            }
        }
        // The sidebar is not told of what is gone.
        let born_again = outcome
            .added_folders
            .iter()
            .filter(|rel| !root.join(rel).is_dir())
            .collect::<Vec<_>>();
        assert!(born_again.is_empty(), "{born_again:?}");
        assert!(outcome.added_or_changed.iter().all(|f| Path::new(&f.path).is_file()));
    }

    #[test]
    fn a_full_pass_overlapped_by_changes_keeps_the_folders_right() {
        overlapped_pass(false);
    }

    #[test]
    fn a_folder_pass_overlapped_by_changes_keeps_the_folders_right() {
        overlapped_pass(true);
    }

    #[test]
    fn a_pass_repairs_a_wrong_folder_count() {
        let (_dir, root, database, scope) = scoped_vault(2);
        let conn = &database.conn;
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        conn.execute("UPDATE vault_folders SET direct_note_count=1", []).unwrap();
        index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let (stored, live) = counts(conn);
        assert_eq!(stored, live);
        assert_eq!(stored, vec![("Folder".to_string(), 0, 2)]);
    }
}

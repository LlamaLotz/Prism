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
use tauri::Emitter;
use walkdir::WalkDir;

use crate::db;
use crate::linker::NoteLinker;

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
    pub added_or_changed: Vec<IndexedFile>,
    pub removed_paths: Vec<String>,
    pub added_folders: Vec<String>,
    pub removed_folders: Vec<String>,
    #[allow(dead_code)]
    pub total_notes: usize,
    #[allow(dead_code)]
    pub total_folders: usize,
}

/// Number of note content reads performed by the indexer (tests assert 0 on
/// an unchanged second run).
static CONTENT_READS: AtomicUsize = AtomicUsize::new(0);

#[allow(dead_code)]
pub fn content_read_count() -> usize {
    CONTENT_READS.load(Ordering::SeqCst)
}

#[allow(dead_code)]
pub fn reset_content_read_count() {
    CONTENT_READS.store(0, Ordering::SeqCst);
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

fn is_markdown(path: &Path) -> bool {
    crate::path_util::is_markdown_path(path)
}

#[derive(Clone)]
struct TreeFile {
    path: PathBuf,
    path_str: String,
    relative_path: String,
    name: String,
    title: String,
    mtime_ns: i64,
    size_bytes: i64,
    updated_at: f64,
    parent_rel: String,
}

impl TreeFile {
    fn indexed(&self) -> IndexedFile {
        IndexedFile {
            path: self.path.to_string_lossy().to_string(),
            relative_path: self.relative_path.clone(),
            name: self.name.clone(),
            title: self.title.clone(),
            updated_at: self.updated_at,
            mtime_ns: self.mtime_ns,
        }
    }
}

struct TreeScan {
    folders: Vec<String>,
    files: Vec<TreeFile>,
}

fn scan_tree(vault_path: &Path) -> TreeScan {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden_component(e.file_name()))
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if entry.depth() == 0 {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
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
        let Ok(rel_native) = path.strip_prefix(vault_path) else {
            continue;
        };
        let relative_path = rel_native.to_string_lossy().to_string();
        let relative_slash = relative_path.replace('\\', "/");
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        let size_bytes = meta.len().min(i64::MAX as u64) as i64;
        let parent_rel = crate::vault_tree::parent_rel_of(&relative_slash);
        files.push(TreeFile {
            // Normalized absolute path (no Windows `\\?\` verbatim prefix) for
            // command responses, delta events and SQLite identities.
            path: PathBuf::from(crate::path_util::path_id(path)),
            path_str: crate::path_util::path_id(path),
            relative_path,
            name,
            title,
            mtime_ns,
            size_bytes,
            updated_at: mtime_ns as f64 / 1_000_000.0,
            parent_rel,
        });
    }
    folders.sort();
    folders.dedup();
    files.sort_by(|a, b| a.path_str.cmp(&b.path_str));
    TreeScan { folders, files }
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
        .map(|f| f.path)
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

fn load_existing_stats(
    conn: &rusqlite::Connection,
    root_key: &str,
) -> Result<HashMap<String, (i64, i64)>, String> {
    let prefix = crate::vault_tree::vault_path_prefix(root_key);
    let prefix_upper = crate::vault_tree::prefix_upper_bound(&prefix);
    let mut out = HashMap::new();
    let mut stmt = conn
        .prepare(
            "SELECT n.id, n.mtime_ns, n.size_bytes
             FROM notes n
             JOIN knowledge_notes k ON k.path = n.id AND k.deleted=0
             WHERE n.mtime_ns IS NOT NULL AND n.size_bytes IS NOT NULL
               AND n.id >= ?1 AND n.id < ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![prefix, prefix_upper], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (id, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
        out.insert(id, (mtime_ns, size_bytes));
    }
    Ok(out)
}

/// Notes read from disk per worker before a single batched writer transaction.
const WRITE_BATCH_SIZE: usize = 2_000;

/// Disk-reader concurrency is capped at two workers even if `MAX_INDEX_WORKERS`
/// grows: reading files is cheap and parallel, while SQLite writes are
/// serialized through a single writer connection (one transaction per batch).
fn run_reader_writer_pool<T, P, W>(
    paths: &[PathBuf],
    prepare: P,
    mut write_batch: W,
) -> Result<(), String>
where
    T: Send + 'static,
    P: Fn(&Path) -> Option<T> + Send + Sync + 'static,
    W: FnMut(Vec<T>) -> Result<(), String>,
{
    if paths.is_empty() {
        return Ok(());
    }
    let workers = MAX_INDEX_WORKERS.min(2).min(paths.len());
    let (batch_tx, batch_rx) = std::sync::mpsc::sync_channel::<Vec<T>>(2);
    let queue = Arc::new(paths.to_vec());
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prepare = Arc::new(prepare);

    let mut readers = Vec::with_capacity(workers);
    for _ in 0..workers {
        let batch_tx = batch_tx.clone();
        let queue = Arc::clone(&queue);
        let next = Arc::clone(&next);
        let prepare = Arc::clone(&prepare);
        readers.push(std::thread::spawn(move || {
            let mut batch = Vec::with_capacity(WRITE_BATCH_SIZE.min(256));
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(path) = queue.get(index) else {
                    break;
                };
                if let Some(item) = prepare(path) {
                    batch.push(item);
                    if batch.len() >= WRITE_BATCH_SIZE {
                        let full = std::mem::replace(
                            &mut batch,
                            Vec::with_capacity(WRITE_BATCH_SIZE.min(256)),
                        );
                        if batch_tx.send(full).is_err() {
                            return;
                        }
                    }
                }
            }
            if !batch.is_empty() {
                let _ = batch_tx.send(batch);
            }
        }));
    }
    drop(batch_tx);

    let mut result = Ok(());
    for batch in batch_rx {
        if let Err(error) = write_batch(batch) {
            result = Err(error);
            break;
        }
    }
    for reader in readers {
        let _ = reader.join();
    }
    result
}

struct PreparedNote {
    path_str: String,
    title: String,
    aliases: Vec<String>,
    content: String,
    mtime_ns: i64,
    size_bytes: i64,
    parent_rel: String,
    targets: Vec<String>,
    meta: Option<IndexedFile>,
}

fn apply_note_in_tx(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    note: &PreparedNote,
    linker: Option<&NoteLinker>,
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
    if let Some(linker) = linker {
        let mentions = linker.find_mentions(&note.content, Some(&note.path_str));
        db::update_backlinks_in_tx(conn, &note.path_str, &mentions, &note.content)?;
    }
    // Keep the deterministic resolved edge cache in sync for this note.
    let _ = conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1",
        rusqlite::params![note.path_str],
    );
    Ok(())
}

/// Applies one batch of note upserts/syncs in a single transaction. A batch
/// that fails falls back to per-row savepoint isolation, so healthy notes in a
/// large batch do not pay nested-savepoint overhead.
fn write_index_batch(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    batch: Vec<PreparedNote>,
    linker: Option<&NoteLinker>,
    errors: &mut Vec<String>,
    changed: &mut Vec<IndexedFile>,
) -> Result<(), String> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let mut fast_ok = true;
    for note in &batch {
        if apply_note_in_tx(&tx, scope, note, linker).is_err() {
            fast_ok = false;
            break;
        }
    }
    if fast_ok {
        tx.commit().map_err(|e| e.to_string())?;
        for note in batch {
            if let Some(meta) = note.meta {
                changed.push(meta);
            }
        }
        return Ok(());
    }
    drop(tx);

    let mut tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    for note in batch {
        let meta = note.meta.clone();
        let outcome: Result<(), String> = {
            let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
            match apply_note_in_tx(&savepoint, scope, &note, linker) {
                Ok(()) => {
                    savepoint.commit().map_err(|e| e.to_string())?;
                    Ok(())
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    Err(error)
                }
            }
        };
        match outcome {
            Ok(()) => {
                if let Some(meta) = meta {
                    changed.push(meta);
                }
            }
            Err(error) => errors.push(error),
        }
    }
    tx.commit().map_err(|e| e.to_string())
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
    index_vault_with_conn_inner(vault_path, conn, scope, job, None)
}

fn index_vault_with_conn_inner(
    vault_path: &Path,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    job: Option<&crate::knowledge::jobs::JobContext>,
    app: Option<&tauri::AppHandle>,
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
    let existing_stats = load_existing_stats(conn, &root_key)?;
    let old_paths: HashSet<String> = existing_stats.keys().cloned().collect();
    let old_folders = load_folder_set(conn, &root_key)?;

    let vault_path_text = root.to_string_lossy().into_owned();
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "scanning", 0, 0, None);
    }
    let scan = scan_tree(&root);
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
    let mut existing: HashSet<String> = HashSet::with_capacity(scan.files.len());
    for file in &scan.files {
        existing.insert(file.path_str.clone());
    }

    let mut meta_by_path: HashMap<PathBuf, TreeFile> = HashMap::new();
    let mut read_paths: Vec<PathBuf> = Vec::new();
    for file in &scan.files {
        if existing_stats.get(&file.path_str) == Some(&(file.mtime_ns, file.size_bytes)) {
            continue;
        }
        read_paths.push(file.path.clone());
        meta_by_path.insert(file.path.clone(), file.clone());
    }

    let linker: Option<Arc<NoteLinker>> = if !read_paths.is_empty()
        && scan.files.len() <= MENTION_INDEX_LIMIT
    {
        crate::knowledge::dictionary(conn, &scope.vault_id)
            .ok()
            .map(|dictionary| Arc::new(NoteLinker::new(dictionary)))
    } else {
        None
    };

    let mut errors: Vec<String> = Vec::new();
    let mut changed_files: Vec<IndexedFile> = Vec::new();
    let scope_pool = scope.clone();
    let linker_read = linker.clone();
    let job_read = job.cloned();
    let job_write = job.cloned();
    let app_events = app.cloned();
    let vault_events = vault_path_text.clone();
    let base_processed = total.saturating_sub(read_paths.len());
    let mut processed_notes = 0usize;
    let mut pending_files: Vec<IndexedFile> = Vec::new();
    let mut last_progress = Instant::now();
    let mut last_batch_emit = Instant::now();
    let _ = &job_read;
    run_reader_writer_pool(
        &read_paths,
        move |path: &Path| {
            if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                return None;
            }
            let meta = meta_by_path.get(path)?;
            CONTENT_READS.fetch_add(1, Ordering::SeqCst);
            let content = std::fs::read_to_string(path).ok()?;
            let aliases = crate::watcher::extract_aliases(&content);
            let targets = db::extract_applied_links(&content);
            Some(PreparedNote {
                path_str: meta.path_str.clone(),
                title: meta.title.clone(),
                aliases,
                content,
                mtime_ns: meta.mtime_ns,
                size_bytes: meta.size_bytes,
                parent_rel: meta.parent_rel.clone(),
                targets,
                meta: Some(meta.indexed()),
            })
        },
        |batch| {
            if let Some(job) = job_write.as_ref() {
                job.check()?;
            }
            let batch_len = batch.len();
            let before = changed_files.len();
            write_index_batch(
                conn,
                &scope_pool,
                batch,
                linker_read.as_deref(),
                &mut errors,
                &mut changed_files,
            )?;
            processed_notes += batch_len;
            let processed = (base_processed + processed_notes).min(total);
            let now = Instant::now();
            if let Some(app_events) = app_events.as_ref() {
                pending_files.extend(changed_files[before..].iter().cloned());
                if pending_files.len() >= STREAM_BATCH_NOTES
                    || now.duration_since(last_batch_emit) >= PROGRESS_INTERVAL
                {
                    if !pending_files.is_empty() {
                        let _ = app_events.emit(
                            "vault-index-batch",
                            IndexBatchEvent {
                                vault_path: vault_events.clone(),
                                files: std::mem::take(&mut pending_files),
                                processed,
                                total,
                            },
                        );
                    }
                    last_batch_emit = now;
                }
                if now.duration_since(last_progress) >= PROGRESS_INTERVAL {
                    let fraction = if total == 0 {
                        0.0
                    } else {
                        0.5 * (processed as f64 / total as f64)
                    };
                    if let Some(job) = job_write.as_ref() {
                        let _ = job.progress(fraction);
                    }
                    emit_index_progress(
                        app_events,
                        &vault_events,
                        "indexing",
                        processed,
                        total,
                        None,
                    );
                    last_progress = now;
                }
            }
            Ok(())
        },
    )?;
    if let Some(error) = errors.first() {
        return Err(error.clone());
    }
    // Drop orphaned tag rows for notes that no longer exist.
    let _ = conn.execute("DELETE FROM tags WHERE note_id NOT IN (SELECT id FROM notes)", []);
    if let Some(app) = app {
        if !pending_files.is_empty() {
            let _ = app.emit(
                "vault-index-batch",
                IndexBatchEvent {
                    vault_path: vault_events.clone(),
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

    // Phase 2: purge index rows for notes missing from disk.
    let mut keep = existing.clone();
    let mut missing_from_vault: Vec<String> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT id FROM notes")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let id = row.map_err(|e| e.to_string())?;
            if crate::path_util::relative_to(&root, Path::new(&id)).is_some() {
                if !existing.contains(&id) {
                    missing_from_vault.push(id);
                }
            } else {
                keep.insert(id);
            }
        }
    }
    for id in missing_from_vault {
        crate::knowledge::remove(conn, &id)?;
    }
    db::purge_stale_notes(conn, &keep)?;

    let removed_paths: Vec<String> = old_paths
        .iter()
        .filter(|path| !existing.contains(*path))
        .cloned()
        .collect();

    // Rebuild durable folder counts from the single tree walk when the tree
    // structure or note parent set changed (no-op reconciliation leaves the
    // cached folder rows untouched).
    let new_folder_set: HashSet<String> = scan.folders.iter().cloned().collect();
    if !changed_files.is_empty()
        || !removed_paths.is_empty()
        || old_folders != new_folder_set
    {
        let note_parents: Vec<String> = scan.files.iter().map(|f| f.parent_rel.clone()).collect();
        crate::vault_tree::rebuild_vault_folders(conn, &root_key, &scan.folders, &note_parents)?;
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

    if let Some(job) = job {
        job.check()?;
        job.progress(1.0)?;
    }
    if let Some(app) = app {
        emit_index_progress(app, &vault_path_text, "linking", total, total, None);
        emit_index_progress(app, &vault_path_text, "complete", total, total, None);
    }

    let mut results: Vec<IndexedFile> = scan.files.iter().map(TreeFile::indexed).collect();
    results.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(IndexOutcome {
        vault: Some(IndexedVault {
            files: results,
            folders: scan.folders.clone(),
            vault_path: vault_path_text,
        }),
        added_or_changed: changed_files,
        removed_paths,
        added_folders,
        removed_folders,
        total_notes: scan.files.len(),
        total_folders: scan.folders.len(),
    })
}

/// Stat-first incremental vault index (activates the vault, opens the DB, and
/// skips reading every unchanged file by matching `(mtime_ns, size_bytes)`).
pub fn index_vault_incremental(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexOutcome, String> {
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let scope = crate::knowledge::activate(&app_handle, &resolved)?;
    let conn = db::init_db(&app_handle)?;
    index_vault_with_conn_inner(&resolved, &conn, &scope, job, Some(&app_handle))
}

/// Public full-vault index returning note metadata + folder list.
pub fn index_vault(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexedVault, String> {
    let resolved = crate::path_util::resolve_vault_root(vault_path)?;
    let resolved_text = resolved.to_string_lossy().into_owned();
    let outcome = index_vault_incremental(&resolved, app_handle, job)?;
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
}

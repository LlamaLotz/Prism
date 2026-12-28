//! Bounded-concurrency vault indexing + self-write suppression mask.
//!
//! The full-vault scan runs in a small fixed worker pool (never fanning out
//! across every core) and streams files one worker at a time, so a large
//! vault is never buffered into memory wholesale and note contents never
//! cross the Tauri IPC boundary.
//!
//! Machine-generated writes (link footers, H1 syncs, rename rewrites) register
//! themselves in [`IGNORE_WRITES`]. The `notify` watcher drops those events
//! immediately instead of re-indexing in a loop, and each entry is cleared
//! after a short debounce window so genuine external edits are never missed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde::Serialize;
use tauri::Emitter;
use walkdir::WalkDir;

use crate::db;
use crate::linker::{LinkMention, NoteLinker};

/// Maximum number of files indexed concurrently. Kept small: every worker owns
/// its own SQLite connection and holds its current file in memory, so more
/// than ~4 workers mostly saturates the disk and bloats memory on big vaults.
pub const MAX_INDEX_WORKERS: usize = 4;

/// How long an app-initiated write stays masked from the watcher.
pub const SELF_WRITE_MASK_MS: u64 = 600;

/// Thread-safe set of paths the app itself is about to (or just did) write.
/// The watcher drops events for these paths; entries are cleared by
/// [`suppress_self_write`] after [`SELF_WRITE_MASK_MS`].
static IGNORE_WRITES: OnceLock<Arc<RwLock<HashSet<PathBuf>>>> = OnceLock::new();

fn ignore_set() -> &'static Arc<RwLock<HashSet<PathBuf>>> {
    IGNORE_WRITES.get_or_init(|| Arc::new(RwLock::new(HashSet::new())))
}

/// Paths queued for un-masking, each with the deadline it becomes eligible.
/// A single sweeper thread drains them, so bulk operations (H1 syncs, note
/// splits) never spawn one thread per write (which piled up hundreds of
/// sleeping threads — and gigabytes of stack — on multi-file operations).
static PENDING_CLEARS: OnceLock<Mutex<Vec<(PathBuf, Instant)>>> = OnceLock::new();
static SWEEPER_STARTED: OnceLock<()> = OnceLock::new();

fn pending_clears() -> &'static Mutex<Vec<(PathBuf, Instant)>> {
    PENDING_CLEARS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registers `path` as an app-initiated write so the watcher ignores it.
pub fn mark_self_write(path: &Path) {
    ignore_set().write().unwrap().insert(path.to_path_buf());
}

/// True when `path` is currently masked as an app-initiated write.
pub fn is_self_write(path: &Path) -> bool {
    ignore_set().read().unwrap().contains(path)
}

/// Un-masks `path` (called after the self-write debounce window elapses).
pub fn clear_self_write(path: &Path) {
    ignore_set().write().unwrap().remove(path);
}

/// Masks `path` and schedules its un-masking after `delay_ms`. The watcher
/// drops the burst of self-write events immediately; the delayed clear
/// re-arms watching for genuine external edits. Un-masking is handled by a
/// single shared sweeper thread (never one thread per write).
pub fn suppress_self_write(path: &Path, delay_ms: u64) {
    mark_self_write(path);
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    pending_clears()
        .lock()
        .unwrap()
        .push((path.to_path_buf(), deadline));
    SWEEPER_STARTED.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(50));
            let mut pending = pending_clears().lock().unwrap();
            let now = Instant::now();
            pending.retain(|(path, deadline)| {
                if *deadline <= now {
                    clear_self_write(path);
                    false
                } else {
                    true
                }
            });
        });
        ()
    });
}

/// Metadata for an indexed note — deliberately *not* the note's content.
/// Content is fetched lazily (one file at a time) when a note is opened.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IndexedFile {
    pub path: String,
    pub relative_path: String,
    pub name: String,
    pub title: String,
    pub updated_at: f64,
}

/// Result of a full vault index: the note metadata plus every folder under
/// the vault (POSIX-style relative paths, e.g. `Projects/Book`). Folders are
/// included even when they contain no notes, so the sidebar can render the
/// real folder structure — not just folders that happen to hold markdown.
/// Above this note count the index command stops returning every note's
/// metadata and the frontend switches to paged queries instead.
pub const LARGE_VAULT_UI_THRESHOLD: usize = 5_000;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IndexedVault {
    pub files: Vec<IndexedFile>,
    pub folders: Vec<String>,
    /// Canonical vault root after resolving mapped drives, symlinks and UNC
    /// spellings. Frontends persist this so every later command uses the same
    /// path identity as the index.
    pub vault_path: String,
    /// True when the response is a bounded snapshot and the frontend must use
    /// paged list/folder commands instead of an in-memory note list.
    #[serde(default)]
    pub truncated: bool,
    /// Total notes in the vault at the time of the response.
    #[serde(default)]
    pub total_notes: usize,
    /// True when a background index/reconcile job is still working.
    #[serde(default)]
    pub indexing: bool,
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

/// True for paths the vault scan must skip: dot-prefixed segments (hidden
/// files/folders) and the extractor's sidecar folder `note metadata/` (which
/// is not a dot-folder, so it needs an explicit name match).
pub fn is_hidden(path: &Path) -> bool {
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s.starts_with('.') || s.eq_ignore_ascii_case("note metadata")
    })
}

fn is_markdown(path: &Path) -> bool {
    crate::path_util::is_markdown_path(path)
}

/// Metadata captured by the directory walk. No file contents are held here.
#[derive(Clone)]
struct ScannedFile {
    path: PathBuf,
    path_id: String,
    relative_path: String,
    name: String,
    title: String,
    mtime_ns: i64,
    size_bytes: i64,
}

impl ScannedFile {
    fn indexed_file(&self) -> IndexedFile {
        IndexedFile {
            path: self.path.to_string_lossy().to_string(),
            relative_path: self.relative_path.clone(),
            name: self.name.clone(),
            title: self.title.clone(),
            updated_at: (self.mtime_ns / 1_000_000) as f64,
        }
    }
}

/// Streams the vault directory into a sorted list of markdown file metadata.
/// Only paths + stats are held — no file contents are buffered here.
/// Cheap bounded preflight: walks directories only until more than
/// `LARGE_VAULT_UI_THRESHOLD` Markdown files are seen, so a fresh large vault
/// can enter paged/background mode immediately instead of blocking the first
/// IPC call on a full index.
pub fn looks_like_large_vault(vault_path: &Path) -> bool {
    let mut count = 0usize;
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e.path()))
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if !entry.file_type().is_file() || is_hidden(path) || !is_markdown(path) {
            continue;
        }
        count += 1;
        if count > LARGE_VAULT_UI_THRESHOLD {
            return true;
        }
    }
    false
}

fn scan_markdown_files(vault_path: &Path) -> Vec<ScannedFile> {
    let mut files: Vec<ScannedFile> = Vec::new();
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e.path()))
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if !entry.file_type().is_file() || is_hidden(path) || !is_markdown(path) {
            continue;
        }
        let Some(meta) = entry.metadata().ok() else {
            continue;
        };
        let Some(relative_path) = path
            .strip_prefix(vault_path)
            .ok()
            .map(|p| p.to_string_lossy().to_string())
        else {
            continue;
        };
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let Some(title) = path.file_stem().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        files.push(ScannedFile {
            path: path.to_path_buf(),
            path_id: crate::path_util::path_id(path),
            relative_path,
            name,
            title,
            mtime_ns: crate::knowledge::file_mtime_ns(&meta),
            size_bytes: meta.len() as i64,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// Builds the sidebar metadata row for one existing note on disk. Used by the
/// targeted `get_notes_metadata` refresh after watcher events so an edit does
/// not require a full vault index.
pub fn indexed_file_metadata(vault_root: &Path, path: &Path) -> Option<IndexedFile> {
    let canonical = crate::path_util::canonical_path(path).ok()?;
    let relative_path = crate::path_util::relative_to(vault_root, &canonical)?;
    let metadata = std::fs::metadata(&canonical).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let name = canonical.file_name()?.to_string_lossy().to_string();
    let title = canonical.file_stem()?.to_string_lossy().to_string();
    let mtime_ns = crate::knowledge::file_mtime_ns(&metadata);
    Some(IndexedFile {
        path: canonical.to_string_lossy().to_string(),
        relative_path: relative_path.to_string_lossy().to_string(),
        name,
        title,
        updated_at: (mtime_ns / 1_000_000) as f64,
    })
}

/// True when the stored stat pair proves the file has not changed since the
/// last successful index. A zero mtime means the row predates the stat columns
/// (or came from a copy that lost timestamps) and is always treated as dirty.
fn stat_unchanged(stored: &HashMap<String, (i64, i64)>, file: &ScannedFile) -> bool {
    matches!(
        stored.get(&file.path_id),
        Some((mtime_ns, size_bytes))
            if *mtime_ns != 0 && *mtime_ns == file.mtime_ns && *size_bytes == file.size_bytes
    )
}

const MAX_MENTION_RESCAN_NOTES: usize = 2_000;

fn collect_note_terms(conn: &rusqlite::Connection, vault_id: &str, path: &str) -> HashSet<String> {
    let mut terms = HashSet::new();
    if let Ok(Some(title)) = conn
        .query_row(
            "SELECT title FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
            rusqlite::params![vault_id, path],
            |r| r.get::<_, String>(0),
        )
        .optional()
    {
        if !title.trim().is_empty() {
            terms.insert(title);
        }
    }
    if crate::knowledge::table_exists(conn, "aliases") {
        if let Ok(mut stmt) = conn.prepare("SELECT alias FROM aliases WHERE note_id=?1") {
            if let Ok(rows) = stmt.query_map([path], |r| r.get::<_, String>(0)) {
                for alias in rows.flatten() {
                    if !alias.trim().is_empty() {
                        terms.insert(alias);
                    }
                }
            }
        }
    }
    terms
}

/// Notes whose indexed text matches a dictionary term (FTS prefilter for the
/// targeted mention rescan after titles/aliases change).
fn fts_candidate_paths(
    conn: &rusqlite::Connection,
    vault_id: &str,
    term: &str,
    limit: usize,
) -> Vec<String> {
    let query = crate::knowledge::search::fts_query(term);
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT n.path FROM knowledge_fts
         JOIN knowledge_notes n ON n.id = knowledge_fts.note_id
         WHERE knowledge_fts MATCH ?1 AND n.vault_id=?2 AND n.deleted=0
         LIMIT ?3",
    ) else {
        return Vec::new();
    };
    stmt.query_map(rusqlite::params![query, vault_id, limit as i64], |r| {
        r.get::<_, String>(0)
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

/// Minimal ScannedFile for an existing path referenced only by URL in the
/// link-graph pass.
fn scanned_file_stub(path: &Path) -> Option<ScannedFile> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy().to_string();
    let title = path.file_stem()?.to_string_lossy().to_string();
    Some(ScannedFile {
        path: path.to_path_buf(),
        path_id: crate::path_util::path_id(path),
        relative_path: name.clone(),
        name,
        title,
        mtime_ns: crate::knowledge::file_mtime_ns(&metadata),
        size_bytes: metadata.len() as i64,
    })
}

/// Computes changed/new files and indexed paths that disappeared from disk
/// from a metadata-only scan. Pure so reconciliation logic is unit-testable.
fn diff_scan(
    scanned: &[ScannedFile],
    stored: &HashMap<String, (i64, i64)>,
) -> (Vec<ScannedFile>, Vec<String>) {
    let mut changed = Vec::new();
    let mut seen = HashSet::with_capacity(scanned.len());
    for file in scanned {
        seen.insert(file.path_id.clone());
        if !stat_unchanged(stored, file) {
            changed.push(file.clone());
        }
    }
    let removed = stored
        .keys()
        .filter(|path| !seen.contains(*path))
        .cloned()
        .collect();
    (changed, removed)
}

/// Metadata-only reconciliation pass used by the watcher after missed/overflowed
/// events and on a slow timer. Only changed files are synced (through the same
/// single-note path as watcher events); removed files are purged. Unlike
/// `index_vault` this emits per-note `vault-changed` events instead of streaming
/// the entire note list, so it is safe to run against huge vaults in the
/// background.
pub fn reconcile_vault_files(
    vault_path: &Path,
    app_handle: &tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<usize, String> {
    let scope = crate::knowledge::current(app_handle)?;
    if !crate::path_util::same_root(&scope.root, vault_path) {
        return Ok(0);
    }
    let scanned = scan_markdown_files(&scope.root);
    let conn = db::init_db(app_handle)?;
    let stored: HashMap<String, (i64, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT path, mtime_ns, size_bytes FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&scope.vault_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
            map.insert(path, (mtime_ns, size_bytes));
        }
        map
    };
    let (changed, removed) = diff_scan(&scanned, &stored);
    let mut touched = 0usize;
    for path in &removed {
        if let Some(job) = job {
            job.check()?;
        }
        crate::watcher::handle_remove(app_handle, Path::new(path));
        touched += 1;
    }
    for file in &changed {
        if let Some(job) = job {
            job.check()?;
        }
        if file.path.is_file() {
            crate::watcher::handle_change(app_handle, &file.path);
            touched += 1;
        }
    }
    // Keep materialized folder counts in sync with the scan; only pay for the
    // recomputation when something changed.
    if touched > 0 || !removed.is_empty() {
        let folders = collect_folder_paths(&scope.root);
        let mut folder_note_counts: HashMap<String, i64> = HashMap::new();
        for file in &scanned {
            let relative = file.relative_path.replace('\\', "/");
            if let Some((folder, _)) = relative.rsplit_once('/') {
                *folder_note_counts.entry(folder.to_string()).or_insert(0) += 1;
            }
        }
        let _ = crate::knowledge::paging::replace_folders(
            &conn,
            &scope.vault_id,
            &folders,
            &folder_note_counts,
        );
    }
    Ok(touched)
}

/// Streams the vault directory into a sorted list of POSIX-style relative
/// folder paths (e.g. `Projects/Book`). Every non-hidden directory under the
/// vault is included — including empty ones — so the sidebar can show the
/// real folder tree even when a folder has no notes yet.
fn collect_folder_paths(vault_path: &Path) -> Vec<String> {
    let mut folders: Vec<String> = Vec::new();
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e.path()))
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if !path.is_dir() || is_hidden(path) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(vault_path) else {
            continue;
        };
        let rel = rel.to_string_lossy().to_string();
        if rel.is_empty() {
            continue; // the vault root itself
        }
        folders.push(rel.replace('\\', "/"));
    }
    folders.sort();
    folders
}

/// Notes read from disk per worker before a single batched writer transaction.
const WRITE_BATCH_SIZE: usize = 16;

/// Disk readers share `MAX_INDEX_WORKERS` (4) threads; reads are parallel while
/// SQLite writes stay serialized through one writer connection (one bounded
/// transaction per batch), keeping the writer lock short.
fn run_reader_writer_pool<I, T, P, W>(items: &[I], prepare: P, mut write_batch: W) -> Result<(), String>
where
    I: Clone + Send + Sync + 'static,
    T: Send + 'static,
    P: Fn(&I) -> Option<T> + Send + Sync + 'static,
    W: FnMut(Vec<T>) -> Result<(), String>,
{
    if items.is_empty() {
        return Ok(());
    }

    let workers = MAX_INDEX_WORKERS.min(items.len());
    // Bounded batch queue: readers back-pressure when the writer is busy, so
    // only a handful of note bodies are ever held in memory.
    let (batch_tx, batch_rx) = std::sync::mpsc::sync_channel::<Vec<T>>(4);
    let queue = Arc::new(items.to_vec());
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prepare = Arc::new(prepare);

    let mut readers = Vec::with_capacity(workers);
    for _ in 0..workers {
        let batch_tx = batch_tx.clone();
        let queue = Arc::clone(&queue);
        let next = Arc::clone(&next);
        let prepare = Arc::clone(&prepare);
        readers.push(std::thread::spawn(move || {
            let mut batch = Vec::with_capacity(WRITE_BATCH_SIZE);
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(item) = queue.get(index) else {
                    break;
                };
                if let Some(prepared) = prepare(item) {
                    batch.push(prepared);
                    if batch.len() >= WRITE_BATCH_SIZE {
                        let full =
                            std::mem::replace(&mut batch, Vec::with_capacity(WRITE_BATCH_SIZE));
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
    meta: Option<IndexedFile>,
}

/// Applies one batch of note upserts/syncs in a single write transaction. Each
/// note runs inside a savepoint so a single corrupt/failed note cannot abort
/// the whole batch.
fn write_index_batch(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    batch: Vec<PreparedNote>,
    results: &mut Vec<IndexedFile>,
    errors: &mut Vec<String>,
) -> Result<(), String> {
    let mut tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let mut completed = Vec::with_capacity(batch.len());
    for note in batch {
        let outcome: Result<Option<bool>, String> = {
            let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
            let step = (|| -> Result<Option<bool>, String> {
                if db::upsert_note_in_tx(
                    &savepoint,
                    &note.path_str,
                    &note.title,
                    &note.path_str,
                    &note.aliases,
                )
                .is_err()
                {
                    return Ok(None);
                }
                let (_, changed) = crate::knowledge::sync_in_tx_with_meta(
                    &savepoint,
                    &scope.vault_id,
                    &note.path_str,
                    &note.content,
                    false,
                )?;
                // Record the file stats even when the content hash matched (a
                // pure `touch`), so the next scan can skip reading this file.
                crate::knowledge::record_file_stat_values(
                    &savepoint,
                    &note.path_str,
                    note.mtime_ns,
                    note.size_bytes,
                )?;
                // Unchanged notes were already tag-reconciled when the vault
                // activated; only new/changed content needs a fresh tag scan.
                if changed {
                    if db::sync_note_tags_in_tx(&savepoint, &note.path_str, &note.content).is_err() {
                        // Tag sync failed inside the savepoint; still leave the
                        // metadata FTS row consistent with the note state.
                        let _ = crate::knowledge::refresh_meta_fts(&savepoint, &note.path_str);
                    }
                    // Keep the legacy flat link table current even when the
                    // full-vault mention pass is skipped for large vaults.
                    let targets = db::extract_applied_links(&note.content);
                    let _ = db::update_links_flat_in_tx(&savepoint, &note.path_str, &targets);
                }
                Ok(Some(changed))
            })();
            match step {
                Ok(Some(changed)) => {
                    savepoint.commit().map_err(|e| e.to_string())?;
                    Ok(Some(changed))
                }
                Ok(None) => {
                    let _ = savepoint.rollback();
                    Ok(None)
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    Err(error)
                }
            }
        };
        match outcome {
            Ok(Some(_)) => completed.push(note),
            Ok(None) => {}
            Err(error) => errors.push(error),
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    for note in completed {
        if let Some(meta) = note.meta {
            results.push(meta);
        }
    }
    Ok(())
}

struct PreparedLink {
    path_str: String,
    content: String,
    mentions: Vec<LinkMention>,
    targets: Vec<String>,
}

fn write_link_batch(conn: &rusqlite::Connection, batch: Vec<PreparedLink>) -> Result<(), String> {
    let mut tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    for item in batch {
        let backlinks_ok = {
            let mut savepoint = tx.savepoint().map_err(|e| e.to_string())?;
            let ok = db::update_backlinks_in_tx(
                &savepoint,
                &item.path_str,
                &item.mentions,
                &item.content,
            )
            .is_ok();
            if ok {
                let _ = savepoint.commit();
            } else {
                let _ = savepoint.rollback();
            }
            ok
        };
        if !backlinks_ok {
            continue;
        }
        if let Ok(mut savepoint) = tx.savepoint() {
            if db::update_links_flat_in_tx(&savepoint, &item.path_str, &item.targets).is_ok() {
                let _ = savepoint.commit();
            } else {
                let _ = savepoint.rollback();
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Indexes every markdown file under `vault_path` with a bounded worker pool:
///  - Phase 1: at most two readers stream files; a single writer upserts notes,
///    aliases and knowledge blocks in one transaction per batch.
///  - Phase 2: purge index rows for files that no longer exist on disk
///    (deleted notes would otherwise linger as "ghosts" in the graph, the
///    backlink panel and the mention dictionary).
///  - Phase 3: rescan each note for unlinked mentions and applied `[[wikilink]]`
///    targets, updating the backlink/link graph in batched transactions.
///
/// Note contents never leave the process; only lightweight metadata is
/// returned so the frontend can render the sidebar without an IPC flood.
pub fn index_vault(
    vault_path: &Path,
    app_handle: tauri::AppHandle,
    job: Option<&crate::knowledge::jobs::JobContext>,
) -> Result<IndexedVault, String> {
    let resolved_root = crate::path_util::resolve_vault_root(vault_path)?;
    let scope = crate::knowledge::activate(&app_handle, &resolved_root)?;
    let vault_root = scope.root.clone();
    let vault_root_id = crate::path_util::path_id(&vault_root);

    // Repair rows written by older builds before the scan: a note saved through
    // `canonicalize` on Windows could exist as `\\?\C:\...`, a mixed-separator
    // variant, and the native path. Those are three SQLite rows (the unique
    // constraint compares exact strings) and therefore three graph nodes.
    // Phase 1 recreates one canonical row for every file on disk. Rows written
    // under an alias root (mapped drive / symlink) are rekeyed first so their
    // ids, history and embeddings survive the transition.
    let conn = db::init_db(&app_handle)?;
    crate::knowledge::reconcile_vault_aliases(&conn, &scope.vault_id, &scope.root)?;
    crate::knowledge::reconcile_paths(&conn, &scope.vault_id)?;

    let vault_path_text = vault_root.to_string_lossy().into_owned();
    emit_index_progress(
        &app_handle,
        &vault_path_text,
        "scanning",
        0,
        0,
        None,
    );
    let scanned = scan_markdown_files(&vault_root);
    let folders = collect_folder_paths(&vault_root);
    let total = scanned.len();
    let large_vault = total > LARGE_VAULT_UI_THRESHOLD;
    emit_index_progress(
        &app_handle,
        &vault_path_text,
        "indexing",
        0,
        total,
        if large_vault {
            None
        } else {
            Some(folders.clone())
        },
    );

    // Load the stored per-file stat pairs so unchanged notes can be skipped
    // without reading their contents. Zero mtimes (rows from before v6) are
    // always treated as changed.
    // Cache the vault size class for per-save dictionary/mention gating.
    let _ = crate::knowledge::index_state_set(
        &conn,
        &scope.vault_id,
        "large_vault",
        if large_vault { "1" } else { "0" },
    );
    let stored_stats: HashMap<String, (i64, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT path, mtime_ns, size_bytes FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&scope.vault_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut map = HashMap::new();
        for row in rows {
            let (path, mtime_ns, size_bytes) = row.map_err(|e| e.to_string())?;
            map.insert(path, (mtime_ns, size_bytes));
        }
        map
    };
    let (changed, removed) = diff_scan(&scanned, &stored_stats);
    let unchanged_count = total.saturating_sub(changed.len());
    drop(stored_stats);

    // Snapshot the title/alias terms of changed and removed notes before
    // those rows are updated/deleted, so phase 3 can target only the notes
    // whose mention links may actually have changed. (Skipped on a full
    // initial/full-rescan pass where every file is scanned anyway.)
    let mut old_terms: HashMap<String, HashSet<String>> = HashMap::new();
    if !large_vault && unchanged_count > 0 {
        for file in &changed {
            old_terms.insert(
                file.path_id.clone(),
                collect_note_terms(&conn, &scope.vault_id, &file.path_id),
            );
        }
        for path in &removed {
            old_terms.insert(
                path.clone(),
                collect_note_terms(&conn, &scope.vault_id, path),
            );
        }
    }

    // Materialize the folder tree (and direct note counts) for paged tree
    // queries. Skip the rewrite on unchanged starts when the stored tree
    // already matches the scan.
    {
        let folder_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_folders WHERE vault_id=?1",
                [&scope.vault_id],
                |r| r.get(0),
            )
            .unwrap_or(-1);
        if !changed.is_empty()
            || !removed.is_empty()
            || folder_rows < 0
            || folder_rows as usize != folders.len()
        {
            let mut folder_note_counts: HashMap<String, i64> = HashMap::new();
            for file in &scanned {
                let relative = file.relative_path.replace('\\', "/");
                if let Some((folder, _)) = relative.rsplit_once('/') {
                    *folder_note_counts.entry(folder.to_string()).or_insert(0) += 1;
                }
            }
            crate::knowledge::paging::replace_folders(
                &conn,
                &scope.vault_id,
                &folders,
                &folder_note_counts,
            )?;
        }
    }

    // ---- Phase 1: upsert new/changed notes (unchanged files are not read) ----
    let mut results: Vec<IndexedFile> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    {
        let job_read = job.cloned();
        let job_write = job.cloned();
        let scope_write = scope.clone();
        let app_events = app_handle.clone();
        let vault_events = vault_path_text.clone();
        let mut processed_notes = 0usize;
        let mut pending_files: Vec<IndexedFile> = Vec::new();
        let mut last_progress = Instant::now();
        let mut last_batch_emit = Instant::now();
        run_reader_writer_pool(
            &changed,
            move |file: &ScannedFile| {
                if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                    return None;
                }
                let content = std::fs::read_to_string(&file.path).ok()?;
                let aliases = crate::watcher::extract_aliases(&content);
                Some(PreparedNote {
                    path_str: file.path_id.clone(),
                    title: file.title.clone(),
                    aliases,
                    content,
                    mtime_ns: file.mtime_ns,
                    size_bytes: file.size_bytes,
                    // Large vaults don't stream per-note metadata batches to the
                    // webview; only progress events are emitted.
                    meta: (!large_vault).then(|| file.indexed_file()),
                })
            },
            |batch| {
                if let Some(job) = job_write.as_ref() {
                    job.check()?;
                }
                let batch_len = batch.len();
                let before = results.len();
                write_index_batch(
                    &conn,
                    &scope_write,
                    batch,
                    &mut results,
                    &mut errors,
                )?;
                processed_notes += batch_len;
                pending_files.extend(results[before..].iter().cloned());
                let processed_so_far = (unchanged_count + processed_notes).min(total);
                let now = Instant::now();
                if pending_files.len() >= STREAM_BATCH_NOTES
                    || now.duration_since(last_batch_emit) >= PROGRESS_INTERVAL
                {
                    let _ = app_events.emit(
                        "vault-index-batch",
                        IndexBatchEvent {
                            vault_path: vault_events.clone(),
                            files: std::mem::take(&mut pending_files),
                            processed: processed_so_far,
                            total,
                        },
                    );
                    last_batch_emit = now;
                }
                if now.duration_since(last_progress) >= PROGRESS_INTERVAL {
                    let processed = processed_so_far;
                    let fraction = if total == 0 {
                        0.0
                    } else {
                        0.5 * (processed as f64 / total as f64)
                    };
                    if let Some(job) = job_write.as_ref() {
                        let _ = job.progress(fraction);
                    }
                    emit_index_progress(
                        &app_events,
                        &vault_events,
                        "indexing",
                        processed,
                        total,
                        None,
                    );
                    last_progress = now;
                }
                Ok(())
            },
        )?;
        if !pending_files.is_empty() {
            let _ = app_events.emit(
                "vault-index-batch",
                IndexBatchEvent {
                    vault_path: vault_events.clone(),
                    files: pending_files,
                    processed: (unchanged_count + processed_notes).min(total),
                    total,
                },
            );
        }
        emit_index_progress(
            &app_events,
            &vault_events,
            "indexing",
            (unchanged_count + processed_notes).min(total),
            total,
            None,
        );
    }

    if let Some(error) = errors.first() {
        return Err(error.clone());
    }
    if let Some(job) = job {
        job.check()?;
        job.progress(0.5)?;
    }
    emit_index_progress(&app_handle, &vault_path_text, "cleaning", total, total, None);
    // ---- Phase 2: purge index rows for notes missing from disk ----
    // Skipped entirely when the metadata scan found no removed notes; the
    // legacy purge helper scans whole tables and is only needed after deletes.
    if !removed.is_empty() {
        for path in &removed {
            let _ = crate::knowledge::pins::on_note_removed(&conn, &scope.vault_id, path);
            crate::knowledge::remove(&conn, path)?;
        }
        // Remove legacy rows for the paths that disappeared from disk instead
        // of scanning every legacy notes/backlinks/links table (O(vault) even
        // when a single file was deleted).
        let legacy_tx = conn
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for path in &removed {
            legacy_tx
                .execute(
                    "DELETE FROM notes WHERE id=?1 OR path=?1",
                    rusqlite::params![path],
                )
                .map_err(|e| e.to_string())?;
            legacy_tx
                .execute("DELETE FROM tags WHERE note_id=?1", rusqlite::params![path])
                .map_err(|e| e.to_string())?;
            legacy_tx
                .execute("DELETE FROM aliases WHERE note_id=?1", rusqlite::params![path])
                .map_err(|e| e.to_string())?;
            legacy_tx
                .execute(
                    "DELETE FROM backlinks WHERE source_path=?1 OR target_path=?1",
                    rusqlite::params![path],
                )
                .map_err(|e| e.to_string())?;
            legacy_tx
                .execute(
                    "DELETE FROM links WHERE source=?1 OR target=?1",
                    rusqlite::params![path],
                )
                .map_err(|e| e.to_string())?;
            legacy_tx
                .execute(
                    "DELETE FROM denied_links WHERE note_path=?1",
                    rusqlite::params![path],
                )
                .map_err(|e| e.to_string())?;
        }
        legacy_tx.commit().map_err(|e| e.to_string())?;
        let _vault_root_id = &vault_root_id;
    }

    // ---- Phase 3: update the link/backlink graph ----
    // Unchanged notes keep their existing graph rows. Changed notes are always
    // rescanned; when a title/alias dictionary term was added or removed, only
    // notes whose text matches that term (via FTS prefilter, capped) are added
    // to the rescan set instead of re-reading the whole vault.
    if !large_vault && (!changed.is_empty() || !removed.is_empty()) {
        let dictionary = crate::knowledge::dictionary(&conn, &scope.vault_id).unwrap_or_default();
        let link_targets: Vec<ScannedFile> = if unchanged_count == 0 {
            changed.clone()
        } else {
            let mut added_terms: HashSet<String> = HashSet::new();
            let mut removed_terms: HashSet<String> = HashSet::new();
            for file in &changed {
                let new_terms = collect_note_terms(&conn, &scope.vault_id, &file.path_id);
                let old = old_terms.get(&file.path_id).cloned().unwrap_or_default();
                for term in &new_terms {
                    if !old.contains(term) {
                        added_terms.insert(term.clone());
                    }
                }
                for term in &old {
                    if !new_terms.contains(term) {
                        removed_terms.insert(term.clone());
                    }
                }
            }
            for path in &removed {
                if let Some(old) = old_terms.get(path) {
                    for term in old {
                        removed_terms.insert(term.clone());
                    }
                }
            }
            let changed_by_id: HashMap<&str, &ScannedFile> = changed
                .iter()
                .map(|file| (file.path_id.as_str(), file))
                .collect();
            let mut targets: HashSet<String> =
                changed.iter().map(|file| file.path_id.clone()).collect();
            for term in added_terms.iter().chain(removed_terms.iter()) {
                if targets.len() >= MAX_MENTION_RESCAN_NOTES {
                    break;
                }
                let remaining = MAX_MENTION_RESCAN_NOTES - targets.len();
                for path in fts_candidate_paths(&conn, &scope.vault_id, term, remaining) {
                    targets.insert(path);
                }
            }
            targets
                .into_iter()
                .filter_map(|path| {
                    if let Some(changed_file) = changed_by_id.get(path.as_str()) {
                        Some((*changed_file).clone())
                    } else {
                        scanned_file_stub(Path::new(&path))
                    }
                })
                .collect()
        };
        let link_total = link_targets.len();
        emit_index_progress(&app_handle, &vault_path_text, "linking", 0, total, None);
        if link_total > 0 {
            let linker = Arc::new(NoteLinker::new(dictionary));
            let linker_read = linker.clone();
            let job_read = job.cloned();
            let job_write = job.cloned();
            let app_events = app_handle.clone();
            let vault_events = vault_path_text.clone();
            let mut processed_links = 0usize;
            let mut last_progress = Instant::now();
            run_reader_writer_pool(
                &link_targets,
                move |file: &ScannedFile| {
                    if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                        return None;
                    }
                    let content = std::fs::read_to_string(&file.path).ok()?;
                    let mentions = linker_read.find_mentions(&content, Some(&file.path_id));
                    // Applied [[wikilinks]] drive the graph; store their target
                    // titles so the D3 graph can be served from SQLite (zero-IPC).
                    let targets = db::extract_applied_links(&content);
                    Some(PreparedLink {
                        path_str: file.path_id.clone(),
                        content,
                        mentions,
                        targets,
                    })
                },
                |batch| {
                    if let Some(job) = job_write.as_ref() {
                        job.check()?;
                    }
                    let batch_len = batch.len();
                    write_link_batch(&conn, batch)?;
                    processed_links += batch_len;
                    let now = Instant::now();
                    if now.duration_since(last_progress) >= PROGRESS_INTERVAL {
                        let processed = processed_links.min(link_total);
                        let fraction = 0.5 + 0.45 * (processed as f64 / link_total as f64);
                        if let Some(job) = job_write.as_ref() {
                            let _ = job.progress(fraction);
                        }
                        emit_index_progress(
                            &app_events,
                            &vault_events,
                            "linking",
                            processed,
                            total,
                            None,
                        );
                        last_progress = now;
                    }
                    Ok(())
                },
            )?;
        }
    }

    if let Some(job) = job {
        job.check()?;
        job.progress(1.0)?;
    }
    emit_index_progress(&app_handle, &vault_path_text, "complete", total, total, None);
    if large_vault {
        return Ok(IndexedVault {
            files: Vec::new(),
            folders: Vec::new(),
            vault_path: vault_path_text,
            truncated: true,
            total_notes: total,
            indexing: false,
        });
    }
    let mut files: Vec<IndexedFile> = scanned.iter().map(|f| f.indexed_file()).collect();
    files.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    let total_notes = files.len();
    Ok(IndexedVault {
        files,
        folders,
        vault_path: vault_path_text,
        truncated: false,
        total_notes,
        indexing: false,
    })
}

/// Starts a background reconciliation/index pass for a previously indexed
/// large vault without blocking the IPC call. A per-vault in-flight guard
/// prevents duplicate background jobs from stacking up.
pub fn spawn_background_index(app_handle: &tauri::AppHandle, vault_root: &Path) {
    static IN_FLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let in_flight = IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    let key = vault_root.to_string_lossy().to_string();
    {
        let Ok(mut set) = in_flight.lock() else {
            return;
        };
        if !set.insert(key.clone()) {
            return;
        }
    }
    let app = app_handle.clone();
    let root = vault_root.to_path_buf();
    std::thread::spawn(move || {
        let result = crate::knowledge::jobs::run(
            &app,
            "INDEX",
            10,
            "index-vault",
            serde_json::json!({"root": key}),
            |job| {
                job.check()?;
                index_vault(&root, app.clone(), Some(job))
            },
        );
        if let Err(error) = result {
            log::warn!("Background vault index failed: {error}");
        }
        if let Ok(mut set) = in_flight.lock() {
            set.remove(&key);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn empty_folders_are_collected() {
        // Temp vault with a nested folder that contains no markdown.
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
        // Hidden dirs are skipped.
        assert!(!folders.iter().any(|f| f.contains(".obsidian")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stat_unchanged_only_skips_matching_nonzero_stats() {
        let mut stored = HashMap::new();
        let file = ScannedFile {
            path: PathBuf::from("/vault/A.md"),
            path_id: "/vault/A.md".to_string(),
            relative_path: "A.md".to_string(),
            name: "A.md".to_string(),
            title: "A".to_string(),
            mtime_ns: 1_700_000_000_000_000_000,
            size_bytes: 42,
        };
        // Missing row => changed.
        assert!(!stat_unchanged(&stored, &file));
        // Zero mtime (pre-v6 row) is always dirty, even if size matches.
        stored.insert("/vault/A.md".to_string(), (0, 42));
        assert!(!stat_unchanged(&stored, &file));
        // Matching mtime + size => unchanged.
        stored.insert(
            "/vault/A.md".to_string(),
            (file.mtime_ns, file.size_bytes),
        );
        assert!(stat_unchanged(&stored, &file));
        // Size changed => dirty.
        stored.insert("/vault/A.md".to_string(), (file.mtime_ns, 41));
        assert!(!stat_unchanged(&stored, &file));
        // mtime changed => dirty.
        stored.insert("/vault/A.md".to_string(), (file.mtime_ns + 1, 42));
        assert!(!stat_unchanged(&stored, &file));
    }

    #[test]
    fn scan_and_metadata_helpers_use_relative_paths_and_skip_hidden() {
        // Not `tempfile::tempdir()`: its `.tmp*` directory prefix is treated as
        // hidden by `is_hidden`, which intentionally skips dot segments.
        let dir = std::env::temp_dir().join(format!(
            "prism_indexer_helpers_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = dir.join("vault");
        std::fs::create_dir_all(root.join("Projects/Book")).unwrap();
        std::fs::write(root.join("note.md"), "# note\n\nbody").unwrap();
        std::fs::write(root.join("Projects/Book/ch1.markdown"), "# ch1").unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(".obsidian/hidden.md"), "hidden").unwrap();

        let scanned = scan_markdown_files(&root);
        let rels: Vec<String> = scanned.iter().map(|f| f.relative_path.clone()).collect();
        assert!(rels.iter().any(|r| r.ends_with("note.md")));
        assert!(rels
            .iter()
            .any(|r| r.contains("Projects") && r.contains("ch1.markdown")));
        assert!(!rels.iter().any(|r| r.contains("hidden")));
        for file in &scanned {
            assert!(file.mtime_ns > 0);
            assert!(file.size_bytes > 0);
            assert_eq!(file.path_id, crate::path_util::path_id(&file.path));
        }
        let meta = indexed_file_metadata(&root, &root.join("note.md")).unwrap();
        assert_eq!(meta.title, "note");
        assert_eq!(meta.name, "note.md");
        assert!(meta.relative_path.ends_with("note.md"));
        assert!(meta.updated_at > 0.0);
        assert!(indexed_file_metadata(&root, &root.join("missing.md")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_scan_reports_changed_and_removed_only() {
        let file = |name: &str, mtime: i64, size: i64| ScannedFile {
            path: PathBuf::from(format!("/vault/{name}")),
            path_id: format!("/vault/{name}"),
            relative_path: name.to_string(),
            name: name.to_string(),
            title: name.trim_end_matches(".md").to_string(),
            mtime_ns: mtime,
            size_bytes: size,
        };
        let scanned = vec![
            file("A.md", 10, 100), // unchanged
            file("B.md", 20, 200), // mtime changed
            file("C.md", 30, 300), // new
        ];
        let mut stored = HashMap::new();
        stored.insert("/vault/A.md".to_string(), (10, 100));
        stored.insert("/vault/B.md".to_string(), (19, 200));
        stored.insert("/vault/Gone.md".to_string(), (5, 50));
        let (changed, mut removed) = diff_scan(&scanned, &stored);
        removed.sort();
        let changed: Vec<_> = changed.into_iter().map(|f| f.name).collect();
        assert_eq!(changed, vec!["B.md", "C.md"]);
        assert_eq!(removed, vec!["/vault/Gone.md"]);
    }

    #[test]
    fn write_index_batch_populates_folder_topics_and_final_meta_fts() {
        let db = crate::db::Database::open(":memory:").unwrap();
        let conn = db.conn;
        let vault_id = crate::knowledge::vault(&conn, Path::new("/vault")).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: PathBuf::from("/vault"),
            generation: "g".to_string(),
        };
        let note = |content: &str, mtime: i64| PreparedNote {
            path_str: "/vault/Projects/A.md".to_string(),
            title: "A".to_string(),
            aliases: vec!["Alpha".to_string()],
            content: content.to_string(),
            mtime_ns: mtime,
            size_bytes: content.len() as i64,
            meta: None,
        };
        let mut results = Vec::new();
        let mut errors = Vec::new();
        write_index_batch(
            &conn,
            &scope,
            vec![note("# A\n@physics", 1)],
            &mut results,
            &mut errors,
        )
        .unwrap();
        assert!(errors.is_empty());
        let folder: String = conn
            .query_row("SELECT folder FROM knowledge_notes WHERE path='/vault/Projects/A.md'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(folder, "Projects");
        let count: i64 = conn
            .query_row("SELECT note_count FROM knowledge_topics WHERE vault_id=(SELECT id FROM knowledge_vaults WHERE root='/vault') AND tag='physics'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let meta_text: String = conn
            .query_row(
                "SELECT f.text FROM knowledge_fts f JOIN knowledge_note_meta m ON m.fts_rowid=f.rowid
                 JOIN knowledge_notes n ON n.id=m.note_id WHERE n.path='/vault/Projects/A.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(meta_text.contains("Alpha"), "{meta_text}");
        assert!(meta_text.contains("physics"), "{meta_text}");

        // Re-sync without the tag: the materialized count is removed and the
        // final metadata row reflects the new tag set.
        write_index_batch(
            &conn,
            &scope,
            vec![note("# A\nno tags", 2)],
            &mut results,
            &mut errors,
        )
        .unwrap();
        let count: i64 = conn
            .query_row("SELECT count(*) FROM knowledge_topics WHERE vault_id=(SELECT id FROM knowledge_vaults WHERE root='/vault') AND tag='physics'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn hidden_and_metadata_paths_are_ignored() {
        // Dot-prefixed segments are skipped.
        assert!(is_hidden(Path::new("/vault/.obsidian/plugins/x.md")));
        assert!(is_hidden(Path::new("/vault/.hidden.md")));
        // The extractor's sidecar folder is skipped regardless of case.
        assert!(is_hidden(Path::new(
            "/vault/Books/note metadata/foo.md.meta.json"
        )));
        assert!(is_hidden(Path::new("/vault/note metadata/foo.md")));
        assert!(is_hidden(Path::new("/vault/Note Metadata/foo.md")));
        // Normal notes are not.
        assert!(!is_hidden(Path::new("/vault/Books/foo.md")));
        assert!(!is_hidden(Path::new("/vault/note.md")));
    }
}

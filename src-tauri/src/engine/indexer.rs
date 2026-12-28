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

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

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
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IndexedVault {
    pub files: Vec<IndexedFile>,
    pub folders: Vec<String>,
    /// Canonical vault root after resolving mapped drives, symlinks and UNC
    /// spellings. Frontends persist this so every later command uses the same
    /// path identity as the index.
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

/// Streams the vault directory into a sorted list of markdown paths. Only the
/// paths are held — no file contents are buffered here.
fn collect_markdown_paths(vault_path: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(vault_path)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e.path()))
        .filter_map(Result::ok)
    {
        let path = entry.path().to_path_buf();
        if !path.is_file() || is_hidden(&path) || !is_markdown(&path) {
            continue;
        }
        paths.push(path);
    }
    paths.sort();
    paths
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

fn file_metadata(vault_path: &Path, path: &Path) -> Option<IndexedFile> {
    let relative_path = path
        .strip_prefix(vault_path)
        .ok()?
        .to_string_lossy()
        .to_string();
    let name = path.file_name()?.to_string_lossy().to_string();
    let title = path.file_stem()?.to_string_lossy().to_string();
    let updated_at = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);

    Some(IndexedFile {
        path: path.to_string_lossy().to_string(),
        relative_path,
        name,
        title,
        updated_at,
    })
}

/// Notes read from disk per worker before a single batched writer transaction.
const WRITE_BATCH_SIZE: usize = 16;

/// Disk-reader concurrency is capped at two workers even if `MAX_INDEX_WORKERS`
/// grows: reading files is cheap and parallel, while SQLite writes are
/// serialized through a single writer connection (one transaction per batch).
fn run_reader_writer_pool<T, P, W>(paths: &[PathBuf], prepare: P, mut write_batch: W) -> Result<(), String>
where
    T: Send + 'static,
    P: Fn(&Path) -> Option<T> + Send + Sync + 'static,
    W: FnMut(Vec<T>) -> Result<(), String>,
{
    if paths.is_empty() {
        return Ok(());
    }

    let workers = MAX_INDEX_WORKERS.min(2).min(paths.len());
    // Bounded batch queue: readers back-pressure when the writer is busy, so
    // only a handful of note bodies are ever held in memory.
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
            let mut batch = Vec::with_capacity(WRITE_BATCH_SIZE);
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(path) = queue.get(index) else {
                    break;
                };
                if let Some(item) = prepare(path) {
                    batch.push(item);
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
    existing: &mut HashSet<String>,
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
                let (_, changed) = crate::knowledge::sync_in_tx(
                    &savepoint,
                    &scope.vault_id,
                    &note.path_str,
                    &note.content,
                )?;
                // Unchanged notes were already tag-reconciled when the vault
                // activated; only new/changed content needs a fresh tag scan.
                if changed {
                    let _ = db::sync_note_tags_in_tx(&savepoint, &note.path_str, &note.content);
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
        existing.insert(note.path_str);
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
    let paths = collect_markdown_paths(&vault_root);
    let folders = collect_folder_paths(&vault_root);
    let total = paths.len();
    emit_index_progress(
        &app_handle,
        &vault_path_text,
        "indexing",
        0,
        total,
        Some(folders.clone()),
    );

    // ---- Phase 1: upsert notes + aliases (2 disk readers, 1 batch writer) ----
    let mut results: Vec<IndexedFile> = Vec::new();
    let mut existing: HashSet<String> = HashSet::new();
    let mut errors: Vec<String> = Vec::new();
    {
        let job_read = job.cloned();
        let job_write = job.cloned();
        let scope_write = scope.clone();
        let vault_root_read = vault_root.clone();
        let app_events = app_handle.clone();
        let vault_events = vault_path_text.clone();
        let mut processed_notes = 0usize;
        let mut pending_files: Vec<IndexedFile> = Vec::new();
        let mut last_progress = Instant::now();
        let mut last_batch_emit = Instant::now();
        run_reader_writer_pool(
            &paths,
            move |path: &Path| {
                if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                    return None;
                }
                let content = std::fs::read_to_string(path).ok()?;
                // Single canonical spelling for every DB write. `sync` normalizes
                // too, but the legacy `notes`/tags/backlink tables below use this
                // value directly.
                let path_str = crate::path_util::path_id(path);
                let title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                let aliases = crate::watcher::extract_aliases(&content);
                let meta = file_metadata(&vault_root_read, path);
                Some(PreparedNote {
                    path_str,
                    title,
                    aliases,
                    content,
                    meta,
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
                    &mut existing,
                    &mut errors,
                )?;
                processed_notes += batch_len;
                pending_files.extend(results[before..].iter().cloned());
                let now = Instant::now();
                if pending_files.len() >= STREAM_BATCH_NOTES
                    || now.duration_since(last_batch_emit) >= PROGRESS_INTERVAL
                {
                    let _ = app_events.emit(
                        "vault-index-batch",
                        IndexBatchEvent {
                            vault_path: vault_events.clone(),
                            files: std::mem::take(&mut pending_files),
                            processed: processed_notes.min(total),
                            total,
                        },
                    );
                    last_batch_emit = now;
                }
                if now.duration_since(last_progress) >= PROGRESS_INTERVAL {
                    let processed = processed_notes.min(total);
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
                    processed: processed_notes.min(total),
                    total,
                },
            );
        }
        emit_index_progress(
            &app_events,
            &vault_events,
            "indexing",
            processed_notes.min(total),
            total,
            None,
        );
    }

    if let Some(error) = errors.first() {
        return Err(error.clone());
    }
    let _ = conn.execute("DELETE FROM tags WHERE note_id NOT IN (SELECT id FROM notes)", []);
    if let Some(job) = job {
        job.check()?;
        job.progress(0.5)?;
    }
    emit_index_progress(&app_handle, &vault_path_text, "cleaning", total, total, None);
    // ---- Phase 2: purge index rows for notes missing from disk ----
    {
        let mut set = existing.clone();
        let paths: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT path FROM notes")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
        };
        for path in paths {
            // Compare the canonical identity; a stale row may still be stored
            // with a mixed-separator or verbatim spelling.
            let id = crate::path_util::path_id(Path::new(&path));
            if !Path::new(&id).starts_with(&vault_root_id) {
                set.insert(path);
            } else if !set.contains(&id) {
                crate::knowledge::remove(&conn, &path)?;
            }
        }
        db::purge_stale_notes(&conn, &set)?;
    }

    // ---- Phase 3: rebuild the link graph (2 disk readers, 1 batch writer) ----
    {
        emit_index_progress(&app_handle, &vault_path_text, "linking", 0, total, None);
        let dictionary = crate::knowledge::dictionary(&conn, &scope.vault_id).unwrap_or_default();
        let linker = Arc::new(NoteLinker::new(dictionary));
        let linker_read = linker.clone();
        let job_read = job.cloned();
        let job_write = job.cloned();
        let app_events = app_handle.clone();
        let vault_events = vault_path_text.clone();
        let mut processed_links = 0usize;
        let mut last_progress = Instant::now();
        run_reader_writer_pool(
            &paths,
            move |path: &Path| {
                if job_read.as_ref().is_some_and(|j| j.check().is_err()) {
                    return None;
                }
                let content = std::fs::read_to_string(path).ok()?;
                let path_str = crate::path_util::path_id(path);
                let mentions = linker_read.find_mentions(&content, Some(&path_str));
                // Applied [[wikilinks]] drive the graph; store their target
                // titles so the D3 graph can be served from SQLite (zero-IPC).
                let targets = db::extract_applied_links(&content);
                Some(PreparedLink {
                    path_str,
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
                    let processed = processed_links.min(total);
                    let fraction = if total == 0 {
                        0.5
                    } else {
                        0.5 + 0.45 * (processed as f64 / total as f64)
                    };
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

    if let Some(job) = job {
        job.check()?;
        job.progress(1.0)?;
    }
    emit_index_progress(&app_handle, &vault_path_text, "complete", total, total, None);
    results.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    Ok(IndexedVault {
        files: results,
        folders,
        vault_path: vault_root.to_string_lossy().into_owned(),
    })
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

use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use rusqlite::{params, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

use crate::db;
use crate::engine::indexer::{
    is_hidden_under, is_self_write, suppress_self_write, SELF_WRITE_MASK_MS,
};

const DEBOUNCE_MS: u64 = 500;
const MAX_DEBOUNCE_MS: u64 = 2_000;
/// Events in one debounce window from which some may have been lost.
const BURST_EVENTS: usize = 100;
const EVENT_CHANNEL_CAPACITY: usize = 8192;
const MAX_FOLDER_RECONCILES: usize = 50;
const MAX_BATCH_FILES: usize = 50;
/// How often places whose mask has ended are looked at.
const MASK_CHECK_MS: u64 = 500;

#[derive(serde::Serialize, Clone)]
pub struct VaultChangePayload {
    pub path: String,
    pub kind: String,
}

fn is_markdown(path: &Path) -> bool {
    crate::path_util::is_markdown_path(path)
}

fn is_folder_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder)
    )
}

#[derive(Default)]
struct RenameState {
    adjacent_from: Option<PathBuf>,
    tracked: HashMap<usize, PathBuf>,
}

impl RenameState {
    fn break_adjacent(&mut self, pending: &mut HashMap<PathBuf, EventKind>) -> bool {
        if let Some(old) = self.adjacent_from.take() {
            removed_from(old, pending);
            true
        } else {
            false
        }
    }

    fn flush_all(&mut self, pending: &mut HashMap<PathBuf, EventKind>) {
        let _ = self.break_adjacent(pending);
        for (_, old) in self.tracked.drain() {
            removed_from(old, pending);
        }
    }
}

/// A rename's old name that no new name followed. A masked one is compared with
/// the disk when its mask ends.
fn removed_from(old: PathBuf, pending: &mut HashMap<PathBuf, EventKind>) {
    if !is_self_write(&old) {
        pending.insert(old, EventKind::Remove(RemoveKind::File));
    }
}

/// Puts a rename among those still to be followed, kept by the new name.
/// Renames of one file in a row are one rename.
fn hold_rename(held: &mut HashMap<PathBuf, PathBuf>, from: PathBuf, to: PathBuf) {
    let first = held.remove(&from).unwrap_or(from);
    held.insert(to, first);
}

/// Takes the renames that have no masked side. The others wait: a masked side
/// only says that the app is writing there, not what the other side holds.
fn due_renames(held: &mut HashMap<PathBuf, PathBuf>) -> Vec<(PathBuf, PathBuf)> {
    let due: Vec<PathBuf> = held
        .iter()
        .filter(|(to, from)| !is_self_write(to) && !is_self_write(from))
        .map(|(to, _)| to.clone())
        .collect();
    due.into_iter()
        .filter_map(|to| held.remove(&to).map(|from| (from, to)))
        .collect()
}

fn rename_sides<'a>(
    renames: impl IntoIterator<Item = (&'a PathBuf, &'a PathBuf)>,
) -> HashSet<String> {
    renames
        .into_iter()
        .flat_map(|(a, b)| [crate::path_util::path_id(a), crate::path_util::path_id(b)])
        .collect()
}

#[derive(Default)]
struct ReconcileState {
    full: bool,
    folders: HashSet<PathBuf>,
}

fn push_reconcile_folder(state: &mut ReconcileState, path: &Path) {
    let id = crate::path_util::path_id(path);
    if !id.is_empty() {
        state.folders.insert(PathBuf::from(id));
    }
}

fn queue_event(
    ev: Event,
    root: &Path,
    pending: &mut HashMap<PathBuf, EventKind>,
    renames: &mut Vec<(PathBuf, PathBuf)>,
    rename_state: &mut RenameState,
    reconcile: &mut ReconcileState,
) -> bool {
    if ev.need_rescan() || matches!(ev.kind, EventKind::Other) {
        crate::vault_tree::note_missed_changes(root);
        rename_state.break_adjacent(pending);
        reconcile.full = true;
        return true;
    }
    if is_folder_event(&ev.kind) {
        let broke = rename_state.break_adjacent(pending);
        if let Some(path) = ev.paths.first() {
            if !is_self_write(path) && !is_hidden_under(root, path) {
                push_reconcile_folder(reconcile, path);
                return true;
            }
        }
        return broke;
    }
    if matches!(
        ev.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both))
    ) && ev.paths.len() >= 2
    {
        let from = ev.paths[0].clone();
        let to = ev.paths[ev.paths.len() - 1].clone();
        let broke = rename_state.break_adjacent(pending);
        let hidden = |path: &Path| is_hidden_under(root, path);
        if from.is_dir() || to.is_dir() {
            let mut queued = broke;
            for path in [&from, &to] {
                if !hidden(path) && !is_self_write(path) {
                    push_reconcile_folder(reconcile, path);
                    queued = true;
                }
            }
            return queued;
        }
        let shown = |path: &Path| !hidden(path) && is_markdown(path);
        if !shown(&from) || !shown(&to) {
            // To the vault this is a note leaving or arriving.
            let mut queued = broke;
            for (path, kind) in [
                (from, EventKind::Remove(RemoveKind::File)),
                (to, EventKind::Create(CreateKind::File)),
            ] {
                if shown(&path) && !is_self_write(&path) {
                    pending.insert(path, kind);
                    queued = true;
                }
            }
            return queued;
        }
        // Linux reports From, To and Both for one rename; pair it once.
        if !renames.last().is_some_and(|last| last.0 == from && last.1 == to) {
            renames.push((from, to));
        }
        return true;
    }
    if matches!(
        ev.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::From))
    ) {
        let Some(from) = ev.paths.first().cloned() else {
            return false;
        };
        if is_hidden_under(root, &from) {
            return rename_state.break_adjacent(pending);
        }
        let broke = rename_state.break_adjacent(pending);
        // A masked note is kept: its new name may be one the app is not writing.
        if !is_markdown(&from) && is_self_write(&from) {
            return broke;
        }
        if !is_markdown(&from) {
            // Rename-from events carry no type on Windows and the path is gone,
            // so this may be a folder (whose name can contain a dot). Paths
            // the index does not know are filtered out before reconciling.
            push_reconcile_folder(reconcile, &from);
            return true;
        }
        if let Some(tracker) = ev.tracker() {
            if let Some(prev) = rename_state.tracked.insert(tracker, from) {
                removed_from(prev, pending);
            }
        } else {
            rename_state.adjacent_from = Some(from);
        }
        return true;
    }
    if matches!(
        ev.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::To))
    ) {
        let Some(to) = ev.paths.first().cloned() else {
            return false;
        };
        if is_hidden_under(root, &to) {
            return rename_state.break_adjacent(pending);
        }
        if to.is_dir() {
            let broke = rename_state.break_adjacent(pending);
            if is_self_write(&to) {
                return broke;
            }
            push_reconcile_folder(reconcile, &to);
            return true;
        }
        if !is_markdown(&to) {
            return rename_state.break_adjacent(pending);
        }
        if let Some(tracker) = ev.tracker() {
            let _ = rename_state.break_adjacent(pending);
            if let Some(from) = rename_state.tracked.remove(&tracker) {
                renames.push((from, to));
            } else if !is_self_write(&to) {
                pending.insert(to, ev.kind);
            }
            return true;
        }
        if let Some(from) = rename_state.adjacent_from.take() {
            renames.push((from, to));
        } else if !is_self_write(&to) {
            pending.insert(to, ev.kind);
        }
        return true;
    }
    let broke = rename_state.break_adjacent(pending);
    let Some(path) = ev.paths.first().cloned() else {
        return broke;
    };
    if is_self_write(&path) || is_hidden_under(root, &path) {
        return broke;
    }
    if path.is_dir() {
        // Folder create/remove events can arrive as Any; Modify events on a
        // directory are metadata noise (e.g. a child save touching mtime).
        if matches!(ev.kind, EventKind::Create(_) | EventKind::Remove(_)) {
            push_reconcile_folder(reconcile, &path);
            return true;
        }
        return broke;
    }
    if !is_markdown(&path) {
        if matches!(ev.kind, EventKind::Remove(kind) if kind != RemoveKind::File) {
            push_reconcile_folder(reconcile, &path);
            return true;
        }
        return broke;
    }
    pending.insert(path, ev.kind);
    true
}

/// Starts a background watcher on `vault_path` that keeps the SQLite index
/// and backlink graph in sync with the files on disk.
pub fn start_vault_watcher(
    vault_path: String,
    app_handle: AppHandle,
    mut stop_rx: oneshot::Receiver<()>,
) -> Result<(), String> {
    let root = PathBuf::from(&vault_path);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(EVENT_CHANNEL_CAPACITY);
    let overflow = Arc::new(AtomicBool::new(false));
    let overflow_cb = Arc::clone(&overflow);
    let root_cb = root.clone();

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        let Ok(event) = res else {
            crate::vault_tree::note_missed_changes(&root_cb);
            return;
        };
        // Drop app-initiated writes (link footers, H1 syncs, rename
        // rewrites) and hidden vault-relative paths so they never trigger
        // a re-indexing loop. The hidden test is relative to the vault,
        // so a vault inside a dot-folder still receives events.
        // A rename has two names, and either may be the one that matters:
        // it is dropped only when both are hidden.
        let rename = matches!(event.kind, EventKind::Modify(ModifyKind::Name(_)));
        let dropped = if rename {
            !event.paths.is_empty()
                && event.paths.iter().all(|path| is_hidden_under(&root_cb, path))
        } else {
            event
                .paths
                .first()
                .is_some_and(|path| is_self_write(path) || is_hidden_under(&root_cb, path))
        };
        if dropped {
            return;
        }
        match tx.try_send(event) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                overflow_cb.store(true, Ordering::SeqCst);
                crate::vault_tree::note_missed_changes(&root_cb);
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    })
    .map_err(|e| e.to_string())?;

    watcher
        .watch(Path::new(&vault_path), RecursiveMode::Recursive)
        .map_err(|e| e.to_string())?;

    // Keep the OS watcher alive for the lifetime of the task. Dropping it when
    // this setup function returns silently disables filesystem notifications.
    tauri::async_runtime::spawn(async move {
        let _watcher = watcher;
        let mut pending: HashMap<PathBuf, EventKind> = HashMap::new();
        let mut renames: Vec<(PathBuf, PathBuf)> = Vec::new();
        // Followed renames wait here while a side is masked: new name to old.
        let mut held: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut rename_state = RenameState::default();
        let mut reconcile = ReconcileState::default();
        let mut first_event: Option<tokio::time::Instant> = None;
        let mut last_event: Option<tokio::time::Instant> = None;
        let mut burst = 0usize;
        // What ended before this watcher ran is covered by the index pass
        // that goes with opening a vault.
        crate::engine::indexer::take_ended_masks(&root);
        let mut mask_check = tokio::time::interval(Duration::from_millis(MASK_CHECK_MS));
        mask_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let deadline = first_event.map(|first| {
                let quiet = last_event.unwrap_or(first) + Duration::from_millis(DEBOUNCE_MS);
                let max_wait = first + Duration::from_millis(MAX_DEBOUNCE_MS);
                quiet.min(max_wait)
            });

            tokio::select! {
                biased;
                _ = &mut stop_rx => {
                    // Nothing is seen from here until a watcher runs again.
                    crate::vault_tree::note_missed_changes(&root);
                    break;
                }
                _ = mask_check.tick() => {
                    let mut ended = crate::engine::indexer::take_ended_masks(&root);
                    let due = due_renames(&mut held);
                    if !ended.is_empty() {
                        // The two sides of a rename are compared together.
                        let paired = rename_sides(
                            held.iter()
                                .chain(renames.iter().map(|(a, b)| (a, b)))
                                .chain(due.iter().map(|(a, b)| (a, b))),
                        );
                        ended.retain(|path| !paired.contains(&crate::path_util::path_id(path)));
                    }
                    if !ended.is_empty() || !due.is_empty() {
                        let app = app_handle.clone();
                        let root_clone = root.clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            check_unmasked(&app, &root_clone, ended, due);
                        })
                        .await;
                    }
                }
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending::<()>().await,
                    }
                }, if deadline.is_some() => {
                    // Drain everything already queued before acting on the
                    // overflow flag: an overflow only means we may have lost
                    // events, so we run one full stat-first reconcile.
                    let mut drained = 0usize;
                    while drained < 100_000 {
                        match rx.try_recv() {
                            Ok(ev) => {
                                queue_event(
                                    ev,
                                    &root,
                                    &mut pending,
                                    &mut renames,
                                    &mut rename_state,
                                    &mut reconcile,
                                );
                                drained += 1;
                                burst += 1;
                            }
                            Err(_) => break,
                        }
                    }
                    rename_state.flush_all(&mut pending);
                    let mut batch = std::mem::take(&mut pending);
                    for (from, to) in std::mem::take(&mut renames) {
                        hold_rename(&mut held, from, to);
                    }
                    if !held.is_empty() {
                        let paired = rename_sides(held.iter());
                        batch.retain(|path, _| !paired.contains(&crate::path_util::path_id(path)));
                    }
                    let due = due_renames(&mut held);
                    let full_reconcile = std::mem::take(&mut reconcile.full);
                    let affected_folders: Vec<PathBuf> =
                        std::mem::take(&mut reconcile.folders).into_iter().collect();
                    let overflowed = overflow.swap(false, Ordering::SeqCst);
                    first_event = None;
                    last_event = None;
                    // Windows drops events silently when its buffer overflows,
                    // so after a burst the index may be missing some.
                    if cfg!(windows) && std::mem::take(&mut burst) >= BURST_EVENTS {
                        crate::vault_tree::note_missed_changes(&root);
                    }
                    if batch.is_empty()
                        && due.is_empty()
                        && affected_folders.is_empty()
                        && !full_reconcile
                        && !overflowed
                    {
                        continue;
                    }
                    let app = app_handle.clone();
                    let root_clone = root.clone();
                    let reason = if overflowed {
                        "overflow"
                    } else {
                        "bulk"
                    };
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        // First, so a note keeps its id and history before a
                        // reconcile can see its old name as gone.
                        if !due.is_empty() {
                            check_unmasked(&app, &root_clone, Vec::new(), due);
                        }
                        if overflowed || full_reconcile {
                            reconcile_vault(&app, &root_clone, reason);
                            return;
                        }
                        let affected_folders = if affected_folders.is_empty() {
                            affected_folders
                        } else {
                            match db::init_db(&app) {
                                Ok(conn) => {
                                    known_affected_folders(&conn, &root_clone, affected_folders)
                                }
                                Err(_) => affected_folders,
                            }
                        };
                        if affected_folders.len() > MAX_FOLDER_RECONCILES {
                            reconcile_vault(&app, &root_clone, reason);
                            return;
                        }
                        if !affected_folders.is_empty() {
                            reconcile_folders(&app, &root_clone, &affected_folders, reason);
                        }
                        // Bounded pieces, so a save never waits behind a
                        // transaction covering thousands of files.
                        let mut batch = batch.into_iter();
                        loop {
                            let piece: HashMap<PathBuf, EventKind> =
                                batch.by_ref().take(MAX_BATCH_FILES).collect();
                            if piece.is_empty() {
                                break;
                            }
                            process_batch(&app, &root_clone, piece, Vec::new());
                        }
                    })
                    .await;
                }
                event = rx.recv() => {
                    match event {
                        Some(ev) => {
                            burst += 1;
                            let now = tokio::time::Instant::now();
                            let queued = queue_event(
                                ev,
                                &root,
                                &mut pending,
                                &mut renames,
                                &mut rename_state,
                                &mut reconcile,
                            );
                            if queued || overflow.load(Ordering::SeqCst) {
                                if first_event.is_none() {
                                    first_event = Some(now);
                                }
                                last_event = Some(now);
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    Ok(())
}

/// What a place whose mask ended needs, to agree with the disk again.
#[derive(Debug, PartialEq)]
enum Unmasked {
    Folder(PathBuf),
    Note(PathBuf, EventKind),
    /// The file has another name, or the same in another letter case.
    Renamed(PathBuf, PathBuf),
}

/// Compares `place` with the index by stat alone; no file is read. `None` when
/// they agree. A folder is left to the folder reconcile, which does the same
/// for all that is in it.
fn unmasked_change(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    place: &Path,
) -> Option<Unmasked> {
    if is_hidden_under(&scope.root, place) {
        return None;
    }
    if place.is_dir() {
        return Some(Unmasked::Folder(place.to_path_buf()));
    }
    if !is_markdown(place) {
        return (!place.exists()).then(|| Unmasked::Folder(place.to_path_buf()));
    }
    let id = crate::path_util::path_id(place);
    let row: Option<(Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT n.mtime_ns,n.size_bytes FROM notes n
             JOIN knowledge_notes k ON k.path=n.id AND k.deleted=0 AND k.vault_id=?2
             WHERE n.id=?1",
            params![id, scope.vault_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()?;
    match fs::symlink_metadata(place) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(match row {
            Some(_) => Unmasked::Note(place.to_path_buf(), EventKind::Remove(RemoveKind::File)),
            // A folder can be named like a note.
            None => Unmasked::Folder(place.to_path_buf()),
        }),
        Err(_) => None,
        Ok(_) => {
            if let Some(spelled) = crate::engine::indexer::spelled_on_disk(&scope.root, place) {
                return match row {
                    Some(_) => Some(Unmasked::Renamed(place.to_path_buf(), spelled)),
                    None => unmasked_change(conn, scope, &spelled),
                };
            }
            let on_disk = crate::vault_tree::stat_for_path(place);
            match row {
                None => Some(Unmasked::Note(
                    place.to_path_buf(),
                    EventKind::Create(CreateKind::File),
                )),
                Some(indexed) if indexed != on_disk => Some(Unmasked::Note(
                    place.to_path_buf(),
                    EventKind::Modify(ModifyKind::Any),
                )),
                Some(_) => None,
            }
        }
    }
}

/// `unmasked_change`, judged while no save is half done: a save holds the
/// mutation lock from writing its file until the index has it, however long a
/// busy database makes that. A file that holds what is indexed under another
/// stat, as some saves leave it, is not a change either.
fn settled_change(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    place: &Path,
) -> Result<Option<Unmasked>, String> {
    let _saves = crate::knowledge::operations::lock_writable(conn)?;
    Ok(judged_change(conn, scope, place))
}

fn judged_change(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    place: &Path,
) -> Option<Unmasked> {
    match unmasked_change(conn, scope, place)? {
        Unmasked::Note(path, EventKind::Modify(_)) if record_same_content(conn, scope, &path) => {
            None
        }
        change => Some(change),
    }
}

/// What a rename from `from` to `to` asks of the index, going by what the disk
/// holds now. The note moves, with its id and history, only when its old file
/// is gone; otherwise each name is compared with the index by itself.
fn renamed_change(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    from: &Path,
    to: &Path,
) -> Result<Vec<Unmasked>, String> {
    let _saves = crate::knowledge::operations::lock_writable(conn)?;
    let shown = |path: &Path| !is_hidden_under(&scope.root, path) && is_markdown(path);
    let there = |path: &Path| crate::relocation::on_disk(&scope.root, path);
    if from != to
        && shown(from)
        && shown(to)
        && !there(from)
        && there(to)
        && to.is_file()
        && is_indexed(conn, from)
        && !is_indexed(conn, to)
    {
        return Ok(vec![Unmasked::Renamed(from.to_path_buf(), to.to_path_buf())]);
    }
    let mut changes: Vec<Unmasked> = judged_change(conn, scope, from).into_iter().collect();
    if let Some(change) = judged_change(conn, scope, to) {
        if !changes.contains(&change) {
            changes.push(change);
        }
    }
    Ok(changes)
}

fn is_indexed(conn: &rusqlite::Connection, path: &Path) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM knowledge_notes WHERE path=?1 AND deleted=0)",
        params![crate::path_util::path_id(path)],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Gives the note's row its new path. What is left of a note once removed from
/// that path makes way: a path has one row.
fn move_knowledge_row(
    conn: &rusqlite::Connection,
    old: &str,
    new: &str,
    title: &str,
) -> Result<(), String> {
    crate::knowledge::record_path_change(conn, old, "note_moved")?;
    let removed: Option<String> = conn
        .query_row(
            "SELECT id FROM knowledge_notes WHERE path=?1 AND deleted<>0",
            params![new],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(id) = removed {
        crate::knowledge::delete_note_fts_rows(conn, &id)?;
        crate::knowledge::delete_note_edges(conn, &id, new)?;
        for sql in [
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1",
            "DELETE FROM knowledge_blocks WHERE note_id=?1",
            "DELETE FROM knowledge_notes WHERE id=?1",
        ] {
            conn.execute(sql, params![id]).map_err(|e| e.to_string())?;
        }
    }
    conn.execute(
        "UPDATE knowledge_notes
         SET path=?1, title=?2, revision=revision+1, updated_at=unixepoch()
         WHERE path=?3",
        params![new, title, old],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether `path` holds the text the index has for it; its stat is then noted.
pub(crate) fn record_same_content(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    path: &Path,
) -> bool {
    let id = crate::path_util::path_id(path);
    let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(path);
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    let indexed: Option<String> = conn
        .query_row(
            "SELECT hash FROM knowledge_notes WHERE path=?1 AND vault_id=?2 AND deleted=0",
            params![id, scope.vault_id],
            |r| r.get(0),
        )
        .optional()
        .unwrap_or(None);
    if indexed.as_deref() != Some(crate::knowledge::blocks::hash(&content).as_str()) {
        return false;
    }
    // Only spares the next comparison a read, so a busy database is no matter.
    let _ = conn.execute(
        "UPDATE notes SET mtime_ns=?2,size_bytes=?3 WHERE id=?1",
        params![id, mtime_ns, size_bytes],
    );
    let _ = conn.execute(
        "UPDATE knowledge_notes SET mtime_ns=?2,size_bytes=?3 WHERE path=?1",
        params![id, mtime_ns, size_bytes],
    );
    true
}

/// What the ended masks of `places` and the renames ask of the index.
fn judge_unmasked(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    places: &[PathBuf],
    renamed: &[(PathBuf, PathBuf)],
    wanted: &dyn Fn() -> bool,
) -> Result<Vec<Unmasked>, String> {
    let mut changes = Vec::new();
    // Renames first: judged alone, an old name would be a removed note.
    for (from, to) in renamed {
        changes.extend(crate::db::retry_busy(wanted, || {
            renamed_change(conn, scope, from, to)
        })?);
    }
    for place in places {
        changes.extend(crate::db::retry_busy(wanted, || {
            settled_change(conn, scope, place)
        })?);
    }
    Ok(changes)
}

/// Picks up what others changed where a mask has just ended, and what renames
/// left behind, and reports it like any other change.
fn check_unmasked(
    app: &AppHandle,
    root: &Path,
    places: Vec<PathBuf>,
    renamed: Vec<(PathBuf, PathBuf)>,
) {
    let Ok(scope) = crate::knowledge::current(app) else {
        return;
    };
    if !crate::path_util::same_root(&scope.root, root) {
        return;
    }
    let wanted = || watched(app, root);
    let conn = match crate::db::retry_busy(&wanted, || db::init_db(app)) {
        Ok(conn) => conn,
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Check after a mask skipped: {error}");
            return;
        }
    };
    let mut folders = Vec::new();
    let mut notes = Vec::new();
    let mut renames = Vec::new();
    let mut full = false;
    let changes = match judge_unmasked(&conn, &scope, &places, &renamed, &wanted) {
        Ok(changes) => changes,
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Check after a mask skipped: {error}");
            return;
        }
    };
    for change in changes {
        match change {
            Unmasked::Folder(folder) => folders.push(folder),
            Unmasked::Note(path, kind) => notes.push((path, kind)),
            Unmasked::Renamed(old, new) => {
                if !is_indexed(&conn, &new) {
                    renames.push((old, new));
                } else if let Some(parent) = new.parent().filter(|p| {
                    !crate::path_util::same_root(p, &scope.root)
                }) {
                    // Both spellings have a row: the reconcile makes one.
                    folders.push(parent.to_path_buf());
                } else {
                    full = true;
                }
            }
        }
    }
    let folders = known_affected_folders(&conn, root, folders);
    if full || folders.len() > MAX_FOLDER_RECONCILES {
        reconcile_vault(app, root, "bulk");
        return;
    }
    if !folders.is_empty() {
        reconcile_folders(app, root, &folders, "bulk");
    }
    let mut notes = notes.into_iter();
    let mut renames = renames.into_iter();
    loop {
        let piece: HashMap<PathBuf, EventKind> = notes.by_ref().take(MAX_BATCH_FILES).collect();
        let renamed: Vec<_> = renames.by_ref().take(MAX_BATCH_FILES).collect();
        if piece.is_empty() && renamed.is_empty() {
            break;
        }
        process_batch(app, root, piece, renamed);
    }
}

/// Drops paths that are neither a folder on disk nor known to the index, such
/// as deleted attachments, whose events look the same as deleted folders.
fn known_affected_folders(
    conn: &rusqlite::Connection,
    root: &Path,
    folders: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let root_key = crate::vault_tree::vault_root_key(root);
    folders
        .into_iter()
        .filter(|folder| {
            if folder.is_dir() {
                return true;
            }
            let id = crate::path_util::path_id(folder);
            let Some(rel) = crate::vault_tree::relative_slashes_from_key(&root_key, &id) else {
                return false;
            };
            let prefix = format!("{id}{}", if id.contains('\\') { '\\' } else { '/' });
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1 AND rel_path=?2)
                     OR EXISTS(SELECT 1 FROM notes WHERE id >= ?3 AND id < ?4)",
                params![
                    root_key,
                    rel,
                    prefix,
                    crate::vault_tree::prefix_upper_bound(&prefix)
                ],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(true)
        })
        .collect()
}

/// Whether the events of `root` still matter.
fn watched(app: &AppHandle, root: &Path) -> bool {
    crate::knowledge::current(app).is_ok_and(|scope| crate::path_util::same_root(&scope.root, root))
}

fn reconcile_vault(app: &AppHandle, root: &Path, reason: &str) {
    let tries = std::cell::Cell::new(0);
    let index = || crate::engine::indexer::index_vault_incremental(root, app.clone(), None);
    match crate::vault_tree::index_in_background(&|| watched(app, root), &tries, index) {
        Ok(outcome) => {
            let root_key = crate::vault_tree::vault_root_key(root);
            let conn = db::init_db(app).ok();
            if tries.get() > 1 {
                crate::vault_tree::emit_tree_resync(app, conn.as_ref(), root, &root_key, reason);
            }
            crate::vault_tree::emit_reconcile_diff_reason(
                app,
                conn.as_ref(),
                root,
                &root_key,
                &outcome,
                reason,
            );
        }
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Watcher reconcile failed: {error}");
        }
    }
}

pub(crate) fn reconcile_folders(app: &AppHandle, root: &Path, folders: &[PathBuf], reason: &str) {
    let tries = std::cell::Cell::new(0);
    let index = || crate::engine::indexer::index_vault_subtrees(root, app.clone(), None, folders);
    match crate::vault_tree::index_in_background(&|| watched(app, root), &tries, index) {
        Ok(outcome) => {
            let root_key = crate::vault_tree::vault_root_key(root);
            let conn = db::init_db(app).ok();
            if tries.get() > 1 {
                crate::vault_tree::emit_tree_resync(app, conn.as_ref(), root, &root_key, reason);
            }
            crate::vault_tree::emit_reconcile_diff_reason(
                app,
                conn.as_ref(),
                root,
                &root_key,
                &outcome,
                reason,
            );
        }
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Watcher subtree reconcile failed: {error}");
        }
    }
}

struct PendingChange {
    path: PathBuf,
    content: String,
    stat: (Option<i64>, Option<i64>),
}

struct PendingRemove {
    path: PathBuf,
}

struct SourceRewrite {
    path: PathBuf,
    path_id: String,
    content: String,
}

struct PendingRename {
    to: PathBuf,
    old_id: String,
    new_id: String,
    old_title: String,
    new_title: String,
    old_rel: String,
    new_rel: String,
    content: String,
}

fn table_exists(conn: &rusqlite::Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// Finds notes whose content may reference the renamed note. Uses the
/// backlinks table when populated, but also scans the flat `links` table and
/// `knowledge_edges` so renames work on large vaults where per-note mention
/// backlinks are intentionally not maintained.
fn rename_sources(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    old_id: &str,
    old_title: &str,
    old_rel: &str,
) -> Result<Vec<String>, String> {
    let mut sources: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |path: String| {
        if path.is_empty() || path == old_id {
            return;
        }
        if crate::path_util::relative_to(&scope.root, Path::new(&path)).is_none() {
            return;
        }
        if seen.insert(path.clone()) {
            sources.push(path);
        }
    };
    if table_exists(conn, "backlinks") {
        let mut stmt = conn
            .prepare("SELECT DISTINCT source_path FROM backlinks WHERE target_path = ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![old_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            push(row.map_err(|e| e.to_string())?);
        }
    }
    let old_no_ext = old_rel
        .strip_suffix(".md")
        .or_else(|| old_rel.strip_suffix(".markdown"))
        .unwrap_or(old_rel)
        .replace('\\', "/");
    let old_rel_slash = old_rel.replace('\\', "/");
    let mut targets: Vec<String> = vec![
        old_title.to_string(),
        old_rel_slash.clone(),
        old_no_ext.clone(),
        format!("{old_title}.md"),
    ];
    targets.retain(|t| !t.is_empty());
    targets.sort_by_key(|t| t.to_lowercase());
    targets.dedup_by_key(|t| t.to_lowercase());
    if table_exists(conn, "links") {
        let mut stmt = conn
            .prepare("SELECT DISTINCT source FROM links WHERE target COLLATE NOCASE = ?1")
            .map_err(|e| e.to_string())?;
        for target in &targets {
            let rows = stmt
                .query_map(params![target], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
    }
    if table_exists(conn, "knowledge_edges") && table_exists(conn, "knowledge_notes") {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT n.path
                 FROM knowledge_edges e
                 JOIN knowledge_notes n ON n.id = e.source
                 WHERE n.vault_id = ?1 AND n.deleted = 0
                   AND e.target_ref COLLATE NOCASE = ?2",
            )
            .map_err(|e| e.to_string())?;
        for target in &targets {
            let rows = stmt
                .query_map(params![scope.vault_id, target], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
    }
    Ok(sources)
}

fn wiki_link_targets_for_rewrite(content: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cursor = 0usize;
    while let Some(offset) = content[cursor..].find("[[") {
        let start = cursor + offset;
        let Some(close) = content[start + 2..].find("]]") else {
            break;
        };
        let end = start + 2 + close;
        cursor = end + 2;
        let inner = &content[start + 2..end];
        let before_alias = inner.split('|').next().unwrap_or(inner);
        let before_anchor = before_alias.split('#').next().unwrap_or(before_alias);
        let trimmed = before_anchor.trim();
        let normalized = trimmed.replace('\\', "/");
        let leading_dot = normalized.strip_prefix("./").unwrap_or(&normalized);
        let target = leading_dot.trim_matches('/');
        if !target.is_empty() && seen.insert(target.to_string()) {
            targets.push(target.to_string());
        }
    }
    targets
}

/// Computes the rewritten content for a source note only if the specific link
/// targets in it resolved to the renamed note before the rename.
#[allow(clippy::too_many_arguments)]
fn compute_rename_source_rewrite(
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    router: &crate::relocation::PathRouter,
    old_id: &str,
    old_title: &str,
    old_rel: &str,
    new_rel: &str,
    new_title: &str,
    source_id: &str,
) -> Result<Option<String>, String> {
    let physical = router.resolve_physical_for_read(&scope.root, Path::new(source_id));
    let Ok(existing) = fs::read_to_string(&physical) else {
        return Ok(None);
    };
    let targets = wiki_link_targets_for_rewrite(&existing);
    if targets.is_empty() {
        return Ok(None);
    }
    let resolved = crate::resolver::resolve_note_refs_with_conn(
        conn,
        &scope.vault_id,
        &scope.root,
        Some(source_id),
        &targets,
        Some(router),
    )?;
    let old_key = crate::path_util::compare_key(&crate::path_util::path_id(Path::new(old_id)));
    let mut allowed: HashSet<String> = HashSet::new();
    for (target, hit) in targets.iter().zip(resolved.iter()) {
        if hit.exists
            && crate::path_util::compare_key(&crate::path_util::path_id(Path::new(&hit.path)))
                == old_key
        {
            allowed.insert(target.clone());
        }
    }
    if allowed.is_empty() {
        return Ok(None);
    }
    let updated = crate::relocation::rewrite_wikilinks_matching(
        &existing,
        "note",
        old_rel,
        new_rel,
        old_title,
        new_title,
        |target| allowed.contains(target),
    );
    if updated == existing {
        Ok(None)
    } else {
        Ok(Some(updated))
    }
}

fn record_note_changed_event(
    conn: &rusqlite::Connection,
    vault_id: &str,
    entity_id: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO knowledge_events(vault_id,kind,entity_id) VALUES (?1,'note_changed',?2)",
        params![vault_id, entity_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Takes the mutation lock and starts the write transaction of a batch. While
/// the database is busy it waits without the lock and tries again: the events
/// of the batch are not seen a second time.
pub(crate) fn begin_batch<'a>(
    conn: &'a rusqlite::Connection,
    wanted: &dyn Fn() -> bool,
) -> Result<
    (
        std::sync::MutexGuard<'static, ()>,
        rusqlite::Transaction<'a>,
    ),
    String,
> {
    crate::db::retry_busy(wanted, || {
        let guard = crate::knowledge::operations::lock_writable(conn)?;
        let tx = crate::db::begin_immediate(conn)?;
        Ok((guard, tx))
    })
}

fn process_batch(
    app_handle: &AppHandle,
    root: &Path,
    batch: HashMap<PathBuf, EventKind>,
    paired_renames: Vec<(PathBuf, PathBuf)>,
) {
    // Events still queued for a vault the user has left are dropped; opening
    // that vault again reconciles it.
    let scope = match crate::knowledge::current(app_handle) {
        Ok(scope) if crate::path_util::same_root(&scope.root, root) => scope,
        _ => return,
    };
    let wanted = || watched(app_handle, root);
    let conn = match crate::db::retry_busy(&wanted, || db::init_db(app_handle)) {
        Ok(conn) => conn,
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Watcher batch skipped: {error}");
            return;
        }
    };
    let root_key = crate::vault_tree::vault_root_key(&scope.root);
    let router = crate::relocation::router_from_app(app_handle);

    // ---- prepare file content before taking the write lock ----
    let mut changes: Vec<PendingChange> = Vec::new();
    let mut removes: Vec<PendingRemove> = Vec::new();
    let mut renames_planned: Vec<PendingRename> = Vec::new();

    for (path, kind) in batch {
        if is_folder_event(&kind)
            || is_self_write(&path)
            || is_hidden_under(root, &path)
            || !is_markdown(&path)
            || path.is_dir()
        {
            continue;
        }
        match kind {
            EventKind::Remove(_) => removes.push(PendingRemove { path }),
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any => {
                let stat = crate::vault_tree::stat_for_path(&path);
                if let Ok(content) = fs::read_to_string(&path) {
                    changes.push(PendingChange { path, content, stat });
                }
            }
            _ => {}
        }
    }

    for (from, to) in paired_renames {
        // Masks are no matter here: the caller saw the old file gone.
        if is_hidden_under(root, &from)
            || is_hidden_under(root, &to)
            || !is_markdown(&from)
            || !is_markdown(&to)
            || from.is_dir()
            || to.is_dir()
        {
            continue;
        }
        let old_id = crate::path_util::path_id(&from);
        let new_id = crate::path_util::path_id(&to);
        let old_title = from
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let new_title = to
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let old_rel = crate::vault_tree::relative_slashes(&scope.root, &from).unwrap_or_default();
        let new_rel = crate::vault_tree::relative_slashes(&scope.root, &to).unwrap_or_default();
        if old_rel.is_empty() || new_rel.is_empty() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&to) else {
            continue;
        };
        renames_planned.push(PendingRename {
            to,
            old_id,
            new_id,
            old_title,
            new_title,
            old_rel,
            new_rel,
            content,
        });
    }

    // ---- one transaction per batch, one savepoint per touched file ----
    let (_mutation, mut tx) = match begin_batch(&conn, &wanted) {
        Ok(begun) => begun,
        Err(error) => {
            crate::vault_tree::note_missed_changes(root);
            log::error!("Watcher batch transaction failed: {error}");
            return;
        }
    };
    let _ = tx.execute_batch("PRAGMA defer_foreign_keys=ON");

    let mut added_notes: Vec<crate::vault_tree::VaultTreeDeltaNote> = Vec::new();
    let mut removed_paths: Vec<String> = Vec::new();
    let mut moved_entries: Vec<crate::vault_tree::VaultTreeDeltaMove> = Vec::new();
    let mut added_folders: Vec<String> = Vec::new();
    let mut changed_paths: Vec<(String, String)> = Vec::new();
    let mut event_paths: Vec<String> = Vec::new();
    let mut dictionary_dirty = false;
    let mut changed_count = 0usize;

    for rename in &mut renames_planned {
        // The wait for the database may have been long.
        if let Ok(content) = fs::read_to_string(&rename.to) {
            rename.content = content;
        }
        // Read, resolve, rewrite and write each source under the operations
        // lock so a concurrent save cannot be overwritten by link rewriting.
        let mut sources: Vec<SourceRewrite> = Vec::new();
        if let Ok(source_paths) = rename_sources(
            &conn,
            &scope,
            &rename.old_id,
            &rename.old_title,
            &rename.old_rel,
        ) {
            for source in source_paths {
                let Ok(Some(updated)) = compute_rename_source_rewrite(
                    &conn,
                    &scope,
                    &router,
                    &rename.old_id,
                    &rename.old_title,
                    &rename.old_rel,
                    &rename.new_rel,
                    &rename.new_title,
                    &source,
                ) else {
                    continue;
                };
                let physical = router.resolve_physical_for_read(&scope.root, Path::new(&source));
                suppress_self_write(&physical, SELF_WRITE_MASK_MS);
                suppress_self_write(Path::new(&source), SELF_WRITE_MASK_MS);
                if crate::atomic_write_note_file(&physical, &updated).is_ok() {
                    sources.push(SourceRewrite {
                        path: physical,
                        path_id: source,
                        content: updated,
                    });
                }
            }
        }

        let outcome = {
            let mut savepoint = match tx.savepoint() {
                Ok(sp) => sp,
                Err(error) => {
                    log::error!("Watcher savepoint failed: {error}");
                    continue;
                }
            };
            match apply_rename_in_tx(app_handle, &savepoint, &scope, &root_key, rename) {
                Ok(outcome) => {
                    if savepoint.commit().is_ok() {
                        Some(outcome)
                    } else {
                        None
                    }
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    log::error!("Watcher rename failed: {error}");
                    None
                }
            }
        };
        if let Some(outcome) = outcome {
            changed_count += 1;
            changed_paths.push((outcome.path.clone(), "renamed".to_string()));
            event_paths.push(rename.new_id.clone());
            moved_entries.push(crate::vault_tree::VaultTreeDeltaMove {
                kind: "note".to_string(),
                old_relative_path: rename.old_rel.clone(),
                new_relative_path: rename.new_rel.clone(),
            });
            added_folders.extend(outcome.added_folders);
            dictionary_dirty |= outcome.dictionary_dirty;
            for source in &sources {
                let source_outcome = {
                    let mut savepoint = match tx.savepoint() {
                        Ok(sp) => sp,
                        Err(error) => {
                            log::error!("Watcher savepoint failed: {error}");
                            continue;
                        }
                    };
                    let mtime = crate::vault_tree::stat_for_path(&source.path);
                    match apply_note_content_in_tx(
                        app_handle,
                        &savepoint,
                        &scope,
                        &root_key,
                        &source.path_id,
                        &source.content,
                        mtime.0,
                        mtime.1,
                    ) {
                        Ok(outcome) => {
                            if savepoint.commit().is_ok() {
                                Some(outcome)
                            } else {
                                None
                            }
                        }
                        Err(error) => {
                            let _ = savepoint.rollback();
                            log::error!("Watcher source rewrite failed: {error}");
                            None
                        }
                    }
                };
                if let Some(outcome) = source_outcome {
                    changed_count += 1;
                    changed_paths.push((source.path_id.clone(), "modified".to_string()));
                    added_folders.extend(outcome.added_folders);
                    if let Some(note) = outcome.added_note {
                        added_notes.push(note);
                    }
                    if outcome.event_changed {
                        event_paths.push(source.path_id.clone());
                    }
                    dictionary_dirty |= outcome.dictionary_dirty;
                }
            }
        }
    }

    for remove in &removes {
        let path_id = crate::path_util::path_id(&remove.path);
        let outcome = {
            let mut savepoint = match tx.savepoint() {
                Ok(sp) => sp,
                Err(error) => {
                    log::error!("Watcher savepoint failed: {error}");
                    continue;
                }
            };
            match apply_remove_in_tx(&savepoint, &root_key, &path_id) {
                Ok(outcome) => {
                    if savepoint.commit().is_ok() {
                        Some(outcome)
                    } else {
                        None
                    }
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    log::error!("Watcher remove failed: {error}");
                    None
                }
            }
        };
        if let Some(outcome) = outcome {
            event_paths.push(path_id.clone());
            if outcome.existed {
                changed_count += 1;
                removed_paths.push(path_id.clone());
                changed_paths.push((path_id, "removed".to_string()));
            }
        }
    }

    for change in &mut changes {
        let path_id = crate::path_util::path_id(&change.path);
        // Saved again while this batch waited for the lock: index the text
        // that is on disk now, never the older copy.
        let current = crate::vault_tree::stat_for_path(&change.path);
        if current != change.stat {
            let Ok(content) = fs::read_to_string(&change.path) else {
                continue;
            };
            change.content = content;
            change.stat = current;
        }
        let (mtime_ns, size_bytes) = change.stat;
        let outcome = {
            let mut savepoint = match tx.savepoint() {
                Ok(sp) => sp,
                Err(error) => {
                    log::error!("Watcher savepoint failed: {error}");
                    continue;
                }
            };
            match apply_note_content_in_tx(
                app_handle,
                &savepoint,
                &scope,
                &root_key,
                &path_id,
                &change.content,
                mtime_ns,
                size_bytes,
            ) {
                Ok(outcome) => {
                    if savepoint.commit().is_ok() {
                        Some(outcome)
                    } else {
                        None
                    }
                }
                Err(error) => {
                    let _ = savepoint.rollback();
                    log::error!("Watcher update failed: {error}");
                    None
                }
            }
        };
        if let Some(outcome) = outcome {
            changed_count += 1;
            changed_paths.push((path_id.clone(), "modified".to_string()));
            added_folders.extend(outcome.added_folders);
            if let Some(note) = outcome.added_note {
                added_notes.push(note);
            }
            if outcome.event_changed {
                event_paths.push(path_id);
            }
            dictionary_dirty |= outcome.dictionary_dirty;
        }
    }

    if let Err(error) = tx.commit() {
        log::error!("Watcher batch commit failed: {error}");
        drop(_mutation);
        // None of the batch is in the index; the disk still has all of it.
        reconcile_vault(app_handle, root, "bulk");
        return;
    }
    drop(_mutation);
    if dictionary_dirty {
        crate::bump_dictionary_revision(app_handle);
    }
    if changed_count > 0 || !event_paths.is_empty() {
        crate::db::note_graph_changed();
    }
    event_paths.sort();
    event_paths.dedup();
    for path in &event_paths {
        let _ = crate::knowledge::publish_path_change(app_handle, &conn, path);
    }

    added_folders.sort();
    added_folders.dedup();
    if changed_count > crate::vault_tree::BULK_RESYNC_THRESHOLD {
        crate::vault_tree::emit_tree_resync(app_handle, Some(&conn), &scope.root, &root_key, "bulk");
    } else if !added_notes.is_empty()
        || !removed_paths.is_empty()
        || !moved_entries.is_empty()
        || !added_folders.is_empty()
    {
        let kind = if !added_notes.is_empty() {
            "created"
        } else if !moved_entries.is_empty() {
            "moved"
        } else {
            "deleted"
        };
        let draft = crate::vault_tree::VaultTreeDeltaDraft {
            kind: kind.to_string(),
            added_notes,
            removed_paths,
            moved_entries,
            added_folders,
            removed_folders: Vec::new(),
        };
        crate::vault_tree::emit_delta_best_effort(
            app_handle,
            Some(&conn),
            &scope.root,
            &root_key,
            draft,
        );
    }

    if changed_paths.len() == 1 {
        let (path, kind) = changed_paths.remove(0);
        let _ = app_handle.emit("vault-changed", VaultChangePayload { path, kind });
    } else if changed_paths.len() > 1 {
        let _ = app_handle.emit(
            "vault-changed",
            VaultChangePayload {
                path: String::new(),
                kind: "batch".to_string(),
            },
        );
    }
}

struct NoteOutcome {
    added_folders: Vec<String>,
    dictionary_dirty: bool,
    added_note: Option<crate::vault_tree::VaultTreeDeltaNote>,
    event_changed: bool,
}

struct RemoveOutcome {
    existed: bool,
}

struct RenameOutcome {
    path: String,
    added_folders: Vec<String>,
    dictionary_dirty: bool,
}

fn apply_note_content_in_tx(
    app_handle: &AppHandle,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    path_id: &str,
    content: &str,
    mtime_ns: Option<i64>,
    size_bytes: Option<i64>,
) -> Result<NoteOutcome, String> {
    let existed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
            params![path_id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let old_aliases = {
        let mut out: Vec<String> = conn
            .prepare("SELECT alias FROM aliases WHERE note_id=?1")
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map(params![path_id], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        out.sort();
        out
    };
    let title = Path::new(path_id)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let aliases = extract_aliases(content);
    let parent_rel = crate::vault_tree::note_parent_rel(&scope.root, path_id);
    db::upsert_note_with_stat_in_tx(
        conn,
        path_id,
        &title,
        path_id,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&parent_rel),
    )?;
    let (knowledge_id, changed) =
        crate::knowledge::sync_in_tx(conn, &scope.vault_id, path_id, content)?;
    if changed {
        record_note_changed_event(conn, &scope.vault_id, &knowledge_id)?;
    }
    db::set_knowledge_note_stat_in_tx(
        conn,
        &scope.vault_id,
        path_id,
        mtime_ns,
        size_bytes,
        Some(&parent_rel),
    )?;
    if changed {
        let _ = db::sync_note_tags_in_tx(conn, path_id, content);
    }
    db::update_links_flat_in_tx(conn, path_id, &db::extract_applied_links(content))?;
    let _ = crate::update_save_mentions(app_handle, conn, &scope.vault_id, path_id, content);
    let added_folders = if !existed {
        crate::vault_tree::adjust_folder_note_count(conn, root_key, &parent_rel, 1)
            .unwrap_or_default()
    } else {
        crate::vault_tree::ensure_folder_chain(conn, root_key, &parent_rel).unwrap_or_default()
    };
    let mut new_aliases: Vec<String> = aliases
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    new_aliases.sort();
    let dictionary_dirty = !existed || old_aliases != new_aliases;
    let added_note = if !existed {
        let relative_path =
            crate::vault_tree::relative_slashes(&scope.root, Path::new(path_id)).unwrap_or_default();
        let updated_at = mtime_ns.unwrap_or(0) / 1_000_000_000;
        Some(crate::vault_tree::VaultTreeDeltaNote {
            path: path_id.to_string(),
            relative_path,
            title,
            updated_at,
        })
    } else {
        None
    };
    Ok(NoteOutcome {
        added_folders,
        dictionary_dirty,
        added_note,
        event_changed: changed,
    })
}

fn apply_remove_in_tx(
    conn: &rusqlite::Connection,
    root_key: &str,
    path_id: &str,
) -> Result<RemoveOutcome, String> {
    crate::topics::mark(conn, path_id);
    let parent_rel: Option<String> = conn
        .query_row(
            "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
            params![path_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let existed = parent_rel.is_some();
    crate::knowledge::remove_in_tx(conn, path_id)?;
    conn.execute(
        "DELETE FROM notes WHERE id=?1 OR path=?1",
        params![path_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM backlinks WHERE source_path=?1 OR target_path=?1",
        params![path_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM links WHERE source=?1 OR target=?1",
        params![path_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1 OR target=?1",
        params![path_id],
    )
    .map_err(|e| e.to_string())?;
    if let Some(parent) = parent_rel {
        let _ = crate::vault_tree::adjust_folder_note_count(conn, root_key, &parent, -1);
    }
    Ok(RemoveOutcome { existed })
}

fn update_path_keyed_table(
    conn: &rusqlite::Connection,
    table: &str,
    column: &str,
    old: &str,
    new: &str,
) -> Result<(), String> {
    if !table_exists(conn, table) {
        return Ok(());
    }
    conn.execute(
        &format!("UPDATE OR REPLACE {table} SET {column}=?1 WHERE {column}=?2"),
        params![new, old],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn apply_rename_in_tx(
    app_handle: &AppHandle,
    conn: &rusqlite::Connection,
    scope: &crate::knowledge::Scope,
    root_key: &str,
    rename: &PendingRename,
) -> Result<RenameOutcome, String> {
    let old_id = rename.old_id.as_str();
    let new_id = rename.new_id.as_str();
    crate::topics::mark(conn, old_id);
    crate::topics::mark(conn, new_id);
    let old_parent: String = conn
        .query_row(
            "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
            params![old_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| crate::vault_tree::note_parent_rel(&scope.root, old_id));
    let old_aliases = {
        let mut out: Vec<String> = conn
            .prepare("SELECT alias FROM aliases WHERE note_id=?1")
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map(params![old_id], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        out.sort();
        out
    };
    if old_id != new_id {
        move_knowledge_row(conn, old_id, new_id, &rename.new_title)?;
    }
    for (table, column) in [
        ("knowledge_embedding_provenance", "path"),
        ("note_history_base", "note_path"),
        ("note_history_deltas", "note_path"),
        ("denied_links", "note_path"),
        ("document_outputs", "path"),
    ] {
        let _ = update_path_keyed_table(conn, table, column, old_id, new_id);
    }
    for (table, column) in [
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("links", "source"),
        ("links", "target"),
        ("resolved_graph_edges", "source"),
        ("resolved_graph_edges", "target"),
    ] {
        let _ = update_path_keyed_table(conn, table, column, old_id, new_id);
    }

    let aliases = extract_aliases(&rename.content);
    let new_parent = crate::vault_tree::note_parent_rel(&scope.root, new_id);
    let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(&rename.to);
    db::upsert_note_with_stat_in_tx(
        conn,
        new_id,
        &rename.new_title,
        new_id,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&new_parent),
    )?;
    // The destination notes row now exists, so FK child rows can move to it
    // before the old row's cascade runs.
    crate::move_note_embedding_rows(conn, old_id, new_id)?;
    if old_id != new_id {
        let _ = conn.execute(
            "DELETE FROM notes WHERE id=?1 OR (path=?1 AND id<>?2)",
            params![old_id, new_id],
        );
    }
    let (knowledge_id, changed) =
        crate::knowledge::sync_in_tx(conn, &scope.vault_id, new_id, &rename.content)?;
    if changed {
        record_note_changed_event(conn, &scope.vault_id, &knowledge_id)?;
    }
    db::set_knowledge_note_stat_in_tx(
        conn,
        &scope.vault_id,
        new_id,
        mtime_ns,
        size_bytes,
        Some(&new_parent),
    )?;
    let _ = db::sync_note_tags_in_tx(conn, new_id, &rename.content);
    db::update_links_flat_in_tx(conn, new_id, &db::extract_applied_links(&rename.content))?;
    let _ = crate::update_save_mentions(app_handle, conn, &scope.vault_id, new_id, &rename.content);
    let added_folders = if old_parent != new_parent {
        let mut added =
            crate::vault_tree::adjust_folder_note_count(conn, root_key, &old_parent, -1)
                .unwrap_or_default();
        added.extend(
            crate::vault_tree::adjust_folder_note_count(conn, root_key, &new_parent, 1)
                .unwrap_or_default(),
        );
        added
    } else {
        crate::vault_tree::ensure_folder_chain(conn, root_key, &new_parent).unwrap_or_default()
    };
    let mut new_aliases: Vec<String> = aliases
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    new_aliases.sort();
    let dictionary_dirty = old_id != new_id || old_aliases != new_aliases;
    Ok(RenameOutcome {
        path: new_id.to_string(),
        added_folders,
        dictionary_dirty,
    })
}

/// Lightweight regex-based YAML frontmatter alias extractor.
/// Supports both inline (`aliases: [A, B]`, `aliases: A, B`) and
/// block list (`aliases:\n  - A\n  - B`) forms.
pub fn extract_aliases(content: &str) -> Vec<String> {
    crate::note_properties::list(content, "aliases")
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{DataChange, Flag};

    #[test]
    fn vault_under_dot_folder_still_receives_note_events_and_ignores_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".hidden-vault");
        fs::create_dir_all(&root).unwrap();
        let note = root.join("Note.md");
        let mut pending = HashMap::new();
        let mut renames = Vec::new();
        let mut rename_state = RenameState::default();
        let mut reconcile = ReconcileState::default();

        let event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(note.clone());
        assert!(queue_event(
            event,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(pending.contains_key(&note));

        let hidden = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(root.join(".prism/secret.md"));
        pending.clear();
        assert!(!queue_event(
            hidden,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(pending.is_empty());

        reconcile = ReconcileState::default();
        let folder = Event::new(EventKind::Create(CreateKind::Folder))
            .add_path(root.join("Folder"));
        assert!(queue_event(
            folder,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(pending.is_empty());
        assert_eq!(reconcile.folders.len(), 1, "folder events reconcile only that folder");

        reconcile = ReconcileState::default();
        let rescan_event = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert!(queue_event(
            rescan_event,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(reconcile.full);

        // Windows emits From then To separately; pair them into a rename.
        let old_note = root.join("Old.md");
        let new_note = root.join("New.md");
        reconcile = ReconcileState::default();
        let from = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
            .add_path(old_note.clone());
        let to = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(new_note.clone());
        assert!(queue_event(
            from,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(queue_event(
            to,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert_eq!(renames, vec![(old_note, new_note)]);
    }

    #[test]
    fn moved_out_folders_are_reconciled_but_unknown_deleted_files_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("Release v1.0")).unwrap();
        fs::write(root.join("Release v1.0/Note.md"), "# Note").unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        fs::remove_dir_all(root.join("Release v1.0")).unwrap();

        let mut pending = HashMap::new();
        let mut renames = Vec::new();
        let mut rename_state = RenameState::default();
        let mut reconcile = ReconcileState::default();
        for name in ["Release v1.0", "photo.png"] {
            queue_event(
                Event::new(EventKind::Remove(RemoveKind::Any)).add_path(root.join(name)),
                &root,
                &mut pending,
                &mut renames,
                &mut rename_state,
                &mut reconcile,
            );
        }
        let folders = known_affected_folders(conn, &root, reconcile.folders.into_iter().collect());
        assert_eq!(folders.len(), 1, "{folders:?}");
        assert!(folders[0].ends_with("Release v1.0"), "{folders:?}");
    }

    #[test]
    fn removing_a_note_keeps_version_history() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        conn.execute(
            "INSERT INTO notes(id,title,path,updated_at) VALUES ('/v/live.md','live','/v/live.md',1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO note_history_base(note_path,original_content) VALUES ('/v/live.md','v0')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO note_history_deltas(note_path,delta_patch) VALUES ('/v/live.md','delta')",
            [],
        )
        .unwrap();
        apply_remove_in_tx(conn, "/v", "/v/live.md").unwrap();
        let base: i64 = conn
            .query_row("SELECT count(*) FROM note_history_base", [], |r| r.get(0))
            .unwrap();
        let deltas: i64 = conn
            .query_row("SELECT count(*) FROM note_history_deltas", [], |r| r.get(0))
            .unwrap();
        assert_eq!((base, deltas), (1, 1), "watcher delete must keep history");
    }

    #[test]
    fn modify_on_directory_does_not_rescan_and_renames_need_tracker_or_adjacency() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let folder = root.join("Folder");
        fs::create_dir_all(&folder).unwrap();
        let mut pending = HashMap::new();
        let mut renames = Vec::new();
        let mut rename_state = RenameState::default();
        let mut reconcile = ReconcileState::default();

        let folder_modify =
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path(folder.clone());
        assert!(!queue_event(
            folder_modify,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(
            !reconcile.full && reconcile.folders.is_empty(),
            "Modify on a directory must be ignored, not reconciled"
        );
        assert!(pending.is_empty());

        // A From and To separated by another event must not be paired.
        let from_a = root.join("A.md");
        let from = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
            .add_path(from_a.clone());
        let other = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(root.join("Other.md"));
        let to_b = root.join("B.md");
        let to = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(to_b.clone());
        assert!(queue_event(
            from,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(queue_event(
            other,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(queue_event(
            to,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile
        ));
        assert!(
            renames.is_empty(),
            "non-adjacent From/To must not be paired: {renames:?}"
        );
        assert!(pending.contains_key(&from_a));
        assert!(pending.contains_key(&to_b));

        // Tracker mismatch must not pair even when adjacent.
        renames.clear();
        pending.clear();
        rename_state = RenameState::default();
        let from_tracked = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
            .add_path(root.join("C.md"))
            .set_tracker(1);
        let to_other_tracker = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(root.join("D.md"))
            .set_tracker(2);
        queue_event(
            from_tracked,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile,
        );
        queue_event(
            to_other_tracker,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile,
        );
        assert!(renames.is_empty(), "tracker mismatch must not pair: {renames:?}");

        // Matching trackers may pair across an intervening event.
        renames.clear();
        pending.clear();
        rename_state = RenameState::default();
        let from_tracked = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
            .add_path(root.join("E.md"))
            .set_tracker(7);
        let other = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(root.join("Other.md"));
        let to_tracked = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(root.join("F.md"))
            .set_tracker(7);
        queue_event(
            from_tracked,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile,
        );
        queue_event(
            other,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile,
        );
        queue_event(
            to_tracked,
            &root,
            &mut pending,
            &mut renames,
            &mut rename_state,
            &mut reconcile,
        );
        assert_eq!(
            renames,
            vec![(root.join("E.md"), root.join("F.md"))],
            "matching tracker should pair"
        );
    }

    #[test]
    fn duplicate_title_rename_only_rewrites_links_that_resolved_to_the_renamed_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("FolderA")).unwrap();
        std::fs::create_dir_all(root.join("FolderB")).unwrap();
        std::fs::write(root.join("FolderA/Old.md"), "# Old A").unwrap();
        std::fs::write(root.join("FolderB/Old.md"), "# Old B").unwrap();
        std::fs::write(root.join("FolderA/SourceA.md"), "See [[Old]].").unwrap();
        std::fs::write(root.join("FolderB/SourceB.md"), "See [[Old]].").unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let router = crate::relocation::PathRouter::default();
        let old_id = crate::path_util::path_id(&root.join("FolderA/Old.md"));
        let source_a = crate::path_util::path_id(&root.join("FolderA/SourceA.md"));
        let source_b = crate::path_util::path_id(&root.join("FolderB/SourceB.md"));
        let rewritten = compute_rename_source_rewrite(
            conn,
            &scope,
            &router,
            &old_id,
            "Old",
            "FolderA/Old.md",
            "FolderA/New.md",
            "New",
            &source_a,
        )
        .unwrap()
        .expect("same-folder link should be rewritten");
        assert!(rewritten.contains("[[New]]"), "{rewritten}");
        let untouched = compute_rename_source_rewrite(
            conn,
            &scope,
            &router,
            &old_id,
            "Old",
            "FolderA/Old.md",
            "FolderA/New.md",
            "New",
            &source_b,
        )
        .unwrap();
        assert!(
            untouched.is_none(),
            "link resolving to FolderB/Old must not be rewritten"
        );
    }

    #[test]
    fn rename_rewrite_sources_do_not_depend_on_backlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("Old.md"), "# Old").unwrap();
        std::fs::write(root.join("Source.md"), "See [[Old]].").unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        conn.execute("DELETE FROM backlinks", []).unwrap();
        let old_id = crate::path_util::path_id(&root.join("Old.md"));
        let sources = rename_sources(conn, &scope, &old_id, "Old", "Old.md").unwrap();
        let source_id = crate::path_util::path_id(&root.join("Source.md"));
        assert!(sources.contains(&source_id), "{sources:?}");
    }

    #[test]
    fn a_removed_note_leaves_the_resolved_edges_right() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = crate::db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let mut paths = Vec::new();
        for (name, body) in [("A.md", "[[B]]"), ("B.md", "[[C]]"), ("C.md", "[[B]]")] {
            let path = crate::path_util::path_id(&root.join(name));
            std::fs::write(&path, body).unwrap();
            let title = name.trim_end_matches(".md");
            crate::db::upsert_note_with_stat(
                conn, &path, title, &path, &[], None, None, Some(""),
            )
            .unwrap();
            crate::knowledge::sync(conn, &vault_id, &path, body).unwrap();
            paths.push(path);
        }
        crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        std::fs::remove_file(&paths[1]).unwrap();
        let tx = crate::db::begin_immediate(conn).unwrap();
        apply_remove_in_tx(&tx, &crate::vault_tree::vault_root_key(&root), &paths[1]).unwrap();
        tx.commit().unwrap();
        let (edges, degrees) = crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        assert_eq!(
            edges,
            vec![
                (paths[0].clone(), "B".to_string()),
                (paths[2].clone(), "B".to_string())
            ]
        );
        assert!(degrees.iter().all(|(node, _)| node != &paths[1]));
        assert!(degrees.contains(&("B".to_string(), 2)));
    }

    #[test]
    fn a_batch_waits_for_a_busy_database_without_the_mutation_lock() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("watch.sqlite");
        let database = crate::db::Database::open(&file).unwrap();
        database
            .conn
            .busy_timeout(std::time::Duration::from_millis(20))
            .unwrap();
        let other = rusqlite::Connection::open(&file).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            // Saves get the mutation lock while the batch waits. Other tests
            // take the same lock, so the poll has to outlast them.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let mut free = false;
            while !free && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(1));
                free = crate::knowledge::operations::try_lock().unwrap().is_some();
            }
            other.execute_batch("COMMIT").unwrap();
            free
        });
        let (guard, tx) = begin_batch(&database.conn, &|| true).unwrap();
        tx.commit().unwrap();
        drop(guard);
        assert!(holder.join().unwrap(), "the lock was held all along");
    }

    #[test]
    fn what_changed_under_a_mask_is_told_by_stat() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("Area")).unwrap();
        for name in ["Same.md", "Edited.md", "Deleted.md", "Case.md"] {
            fs::write(root.join(name), "body").unwrap();
        }
        let database = db::Database::open(":memory:").unwrap();
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(&database.conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        fs::write(root.join("Edited.md"), "a longer body").unwrap();
        fs::write(root.join("New.md"), "new").unwrap();
        fs::remove_file(root.join("Deleted.md")).unwrap();

        // Places are spelled as the rows are, not as `join` spells them.
        let at = |name: &str| PathBuf::from(crate::path_util::path_id(&root.join(name)));
        let change = |name: &str| unmasked_change(&database.conn, &scope, &at(name));
        let note = |name: &str, kind| Some(Unmasked::Note(at(name), kind));
        assert_eq!(change("Same.md"), None);
        assert_eq!(change("Never there.md"), Some(Unmasked::Folder(at("Never there.md"))));
        assert_eq!(
            change("Edited.md"),
            note("Edited.md", EventKind::Modify(ModifyKind::Any))
        );
        assert_eq!(
            change("New.md"),
            note("New.md", EventKind::Create(CreateKind::File))
        );
        assert_eq!(
            change("Deleted.md"),
            note("Deleted.md", EventKind::Remove(RemoveKind::File))
        );
        assert_eq!(change("Area"), Some(Unmasked::Folder(at("Area"))));
        assert_eq!(change("Gone"), Some(Unmasked::Folder(at("Gone"))));
        if cfg!(windows) {
            fs::rename(root.join("Case.md"), root.join("case.md")).unwrap();
            assert_eq!(
                change("Case.md"),
                Some(Unmasked::Renamed(at("Case.md"), at("case.md")))
            );
        }
    }

    /// The mask of a save can end while the save still waits for the database.
    #[test]
    fn a_save_that_is_not_indexed_yet_is_not_an_outside_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("Note.md"), "first").unwrap();
        let file = root.join(".test.sqlite");
        let database = db::Database::open(&file).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let note = PathBuf::from(crate::path_util::path_id(&root.join("Note.md")));
        let id = note.to_string_lossy().into_owned();

        // A save writes its file and indexes it later, holding the lock.
        let (written, wrote) = std::sync::mpsc::channel();
        let (path, vault_id) = (note.clone(), scope.vault_id.clone());
        let save = std::thread::spawn(move || {
            let other = db::Database::open(&file).unwrap();
            let _saving = crate::knowledge::operations::lock().unwrap();
            fs::write(&path, "first, and more").unwrap();
            written.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));
            // As a streamed save leaves it: the text, and not the stat.
            crate::knowledge::sync(&other.conn, &vault_id, &id, "first, and more").unwrap();
        });
        wrote.recv().unwrap();
        assert_eq!(settled_change(conn, &scope, &note).unwrap(), None);
        save.join().unwrap();
        assert_eq!(unmasked_change(conn, &scope, &note), None, "the stat was noted");

        fs::write(&note, "somebody else's text").unwrap();
        assert_eq!(
            settled_change(conn, &scope, &note).unwrap(),
            Some(Unmasked::Note(note.clone(), EventKind::Modify(ModifyKind::Any)))
        );
    }

    /// The events behind an ended mask are not seen a second time.
    #[test]
    fn a_change_behind_a_mask_outlasts_a_busy_database() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("Note.md"), "first").unwrap();
        fs::write(root.join("Old.md"), "moved").unwrap();
        let file = root.join(".test.sqlite");
        let database = db::Database::open(&file).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(50)).unwrap();
        let at = |name: &str| PathBuf::from(crate::path_util::path_id(&root.join(name)));
        // Another connection writes for longer than this one waits.
        let hold = || {
            let other = rusqlite::Connection::open(&file).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(600));
                other.execute_batch("COMMIT").unwrap();
            })
        };

        fs::write(root.join("Note.md"), "somebody else's text").unwrap();
        let holder = hold();
        let changes = judge_unmasked(conn, &scope, &[at("Note.md")], &[], &|| true);
        holder.join().unwrap();
        assert_eq!(
            changes,
            Ok(vec![Unmasked::Note(at("Note.md"), EventKind::Modify(ModifyKind::Any))])
        );

        fs::rename(root.join("Old.md"), root.join("New.md")).unwrap();
        let pair = [(at("Old.md"), at("New.md"))];
        let holder = hold();
        let changes = judge_unmasked(conn, &scope, &[], &pair, &|| true);
        holder.join().unwrap();
        assert_eq!(
            changes,
            Ok(vec![Unmasked::Renamed(at("Old.md"), at("New.md"))])
        );

        // Given up, it is an error and never "nothing changed".
        let holder = hold();
        let given_up = judge_unmasked(conn, &scope, &[at("Note.md")], &[], &|| false);
        holder.join().unwrap();
        assert!(given_up.is_err(), "{given_up:?}");
    }

    /// The pairs and the single paths a From and a To event leave behind.
    fn queued_rename(
        root: &Path,
        from: &Path,
        to: &Path,
    ) -> (Vec<(PathBuf, PathBuf)>, HashMap<PathBuf, EventKind>) {
        let mut pending = HashMap::new();
        let mut renames = Vec::new();
        let mut rename_state = RenameState::default();
        let mut reconcile = ReconcileState::default();
        for (mode, path) in [(RenameMode::From, from), (RenameMode::To, to)] {
            queue_event(
                Event::new(EventKind::Modify(ModifyKind::Name(mode))).add_path(path.into()),
                root,
                &mut pending,
                &mut renames,
                &mut rename_state,
                &mut reconcile,
            );
        }
        rename_state.flush_all(&mut pending);
        (renames, pending)
    }

    #[test]
    fn a_rename_with_a_masked_side_stays_a_pair() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (one, two) = (root.join("Case one.md"), root.join("Case two.md"));
        for masked in [&one, &two] {
            let mask = crate::engine::indexer::hold_mask(std::slice::from_ref(masked));
            let (renames, _) = queued_rename(&root, &one, &two);
            assert_eq!(renames, vec![(one.clone(), two.clone())], "{masked:?}");
            drop(mask);
        }
    }

    #[test]
    fn a_rename_out_of_sight_leaves_the_note_side_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let note = root.join("x.md");
        for other in [root.join("x.txt"), root.join(".hidden").join("x.md")] {
            let (renames, pending) = queued_rename(&root, &note, &other);
            assert!(renames.is_empty(), "{other:?}");
            assert!(matches!(pending.get(&note), Some(EventKind::Remove(_))), "{other:?}");
            let (renames, pending) = queued_rename(&root, &other, &note);
            assert!(renames.is_empty(), "{other:?}");
            assert!(pending.contains_key(&note), "{other:?}");
        }
    }

    #[test]
    fn a_rename_of_both_names_at_once_out_of_sight_keeps_the_note_side() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let note = root.join("x.md");
        for other in [root.join("x.txt"), root.join(".hidden").join("x.md")] {
            for (from, to) in [(&note, &other), (&other, &note)] {
                let mut pending = HashMap::new();
                let mut renames = Vec::new();
                queue_event(
                    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                        .add_path(from.clone())
                        .add_path(to.clone()),
                    &root,
                    &mut pending,
                    &mut renames,
                    &mut RenameState::default(),
                    &mut ReconcileState::default(),
                );
                assert!(renames.is_empty() && pending.len() == 1, "{from:?} {to:?}");
                assert_eq!(
                    matches!(pending.get(&note), Some(EventKind::Remove(_))),
                    from == &note
                );
            }
        }
    }

    #[test]
    fn a_rename_waits_for_its_masks_and_renames_in_a_row_are_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let [a, b, c] = ["a.md", "b.md", "c.md"].map(|name| root.join(name));
        let mask = crate::engine::indexer::hold_mask(std::slice::from_ref(&a));
        let mut held = HashMap::new();
        hold_rename(&mut held, a.clone(), b.clone());
        assert!(due_renames(&mut held).is_empty());
        hold_rename(&mut held, b.clone(), c.clone());
        drop(mask);
        std::thread::sleep(std::time::Duration::from_millis(
            crate::engine::indexer::MASK_LINGER_MS + 400,
        ));
        assert_eq!(due_renames(&mut held), vec![(a, c)]);
        assert!(held.is_empty());
    }

    #[test]
    fn a_rename_moves_the_note_only_when_its_old_file_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for name in ["Case one", "Moved", "Text", "Hidden", "Cased"] {
            fs::write(root.join(format!("{name}.md")), name).unwrap();
        }
        let database = db::Database::open(&root.join(".test.sqlite")).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let at = |name: &str| PathBuf::from(crate::path_util::path_id(&root.join(name)));
        let changes =
            |from: &str, to: &str| renamed_change(conn, &scope, &at(from), &at(to)).unwrap();
        let rename = |from: &str, to: &str| fs::rename(root.join(from), root.join(to)).unwrap();
        let created = |name: &str| Unmasked::Note(at(name), EventKind::Create(CreateKind::File));
        let removed = |name: &str| Unmasked::Note(at(name), EventKind::Remove(RemoveKind::File));

        // Renamed as the editor saved: the save made the old name again.
        rename("Case one.md", "Case two.md");
        fs::write(root.join("Case one.md"), "typed since").unwrap();
        crate::knowledge::sync(conn, &scope.vault_id, &at("Case one.md").to_string_lossy(), "typed since")
            .unwrap();
        assert_eq!(changes("Case one.md", "Case two.md"), vec![created("Case two.md")]);

        rename("Moved.md", "Elsewhere.md");
        assert_eq!(
            changes("Moved.md", "Elsewhere.md"),
            vec![Unmasked::Renamed(at("Moved.md"), at("Elsewhere.md"))]
        );

        rename("Text.md", "Text.txt");
        assert_eq!(changes("Text.md", "Text.txt"), vec![removed("Text.md")]);

        fs::create_dir(root.join(".hidden")).unwrap();
        rename("Hidden.md", ".hidden/Hidden.md");
        assert_eq!(changes("Hidden.md", ".hidden/Hidden.md"), vec![removed("Hidden.md")]);
        rename(".hidden/Hidden.md", "Back.md");
        assert_eq!(changes(".hidden/Hidden.md", "Back.md"), vec![created("Back.md")]);

        if cfg!(windows) {
            rename("Cased.md", "cased.md");
            assert_eq!(
                changes("Cased.md", "cased.md"),
                vec![Unmasked::Renamed(at("Cased.md"), at("cased.md"))]
            );
        }
    }

    #[test]
    fn a_note_can_take_the_name_of_one_removed_before() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = db::Database::open(&root.join(".test.sqlite")).unwrap();
        let conn = &database.conn;
        let vault = crate::knowledge::vault(conn, &root).unwrap();
        let [old, new] = ["Old.md", "New.md"]
            .map(|name| crate::path_util::path_id(&root.join(name)));
        crate::knowledge::sync(conn, &vault, &new, "gone").unwrap();
        crate::knowledge::remove_in_tx(conn, &new).unwrap();
        let (id, _) = crate::knowledge::sync(conn, &vault, &old, "kept").unwrap();

        move_knowledge_row(conn, &old, &new, "New").unwrap();

        let now: (String, String) = conn
            .query_row(
                "SELECT id,path FROM knowledge_notes WHERE deleted=0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(now, (id, new));
    }
}

//! Removes the index rows of a deleted folder, without holding up saving.
//!
//! In two passes of short transactions, each of a few notes or about
//! [`HOLD_BUDGET`], with pauses so that other writers get in. [`hide`]
//! takes the notes out of everything the app shows: it marks them deleted and
//! drops the light rows that readers reach by path. [`drain`] then removes the
//! heavy rows (search index, links of the text, vectors). Both are recorded in
//! `purge_queue`, so a run cut short is finished when the vault is next opened.
//!
//! A note is only hidden while its file is missing, and the heavy rows kept
//! under its path are only removed while no new note has that path, so what is
//! created at the same place meanwhile keeps its own rows.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};

use crate::resolver::STEP_PAUSE;
use crate::{db, knowledge, vault_tree};

/// The most notes taken out of view in one transaction.
const HIDE_BATCH: usize = 100;
/// The most notes whose heavy rows go in one transaction.
const PURGE_BATCH: usize = 25;
/// Notes done between looks at the clock, and the least a transaction does.
/// The first pass takes up to [`HIDE_STEP_MAX`] while they go quickly: each
/// step runs its statements once, whatever its size.
const HIDE_STEP: usize = 10;
const HIDE_STEP_MAX: usize = 40;
const PURGE_STEP: usize = 5;
/// About the longest a transaction of either pass goes on.
const HOLD_BUDGET: Duration = Duration::from_millis(100);
/// The first pass pauses after holding the lock for this long, so that the
/// pauses add little to the time the user waits.
const HIDE_HELD_BEFORE_PAUSE: Duration = Duration::from_millis(300);

/// Folders whose files are being removed right now.
static DELETING: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn deleting() -> std::sync::MutexGuard<'static, Vec<String>> {
    DELETING.lock().unwrap_or_else(|e| e.into_inner())
}

fn folder_key(path: &Path) -> String {
    let key = crate::path_util::compare_key(&crate::path_util::path_id(path));
    key.trim_end_matches(['/', '\\']).to_string()
}

/// Held while a folder's files are removed, so nothing is written into it.
pub(crate) struct Deleting(String);

impl Deleting {
    pub(crate) fn new(folder: &Path) -> Self {
        let key = folder_key(folder);
        deleting().push(key.clone());
        Self(key)
    }
}

impl Drop for Deleting {
    fn drop(&mut self) {
        let mut folders = deleting();
        if let Some(at) = folders.iter().position(|folder| *folder == self.0) {
            folders.swap_remove(at);
        }
    }
}

/// Whether `key` is the folder or something below it, both from [`folder_key`].
fn is_within(key: &str, folder: &str) -> bool {
    key.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
}

/// Tells the paths in a folder that is being deleted, or has been asked to be.
pub(crate) fn in_deleted_folders(
    conn: &Connection,
    vault_id: &str,
) -> Result<impl Fn(&str) -> bool, String> {
    let mut stmt = conn
        .prepare_cached("SELECT path FROM purge_queue WHERE vault_id=?1 AND folder=1")
        .map_err(error)?;
    let asked = stmt
        .query_map([vault_id], |r| r.get::<_, String>(0))
        .map_err(error)?
        .map(|folder| folder.map(|folder| folder_key(Path::new(&folder))))
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    Ok(move |path: &str| {
        let path = Path::new(path);
        check_not_deleting(path).is_err() || {
            !asked.is_empty() && {
                let key = folder_key(path);
                asked.iter().any(|folder| is_within(&key, folder))
            }
        }
    })
}

/// Refuses a path inside a folder that is being deleted.
pub(crate) fn check_not_deleting(path: &Path) -> Result<(), String> {
    let folders = deleting();
    if folders.is_empty() {
        return Ok(());
    }
    let key = folder_key(path);
    if folders.iter().any(|folder| is_within(&key, folder)) {
        return Err("CONFLICT: This folder is being deleted".into());
    }
    Ok(())
}

fn error(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Records that the notes under `folder` (a path id) are to be removed.
pub(crate) fn request(conn: &Connection, vault_id: &str, folder: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR IGNORE INTO purge_queue(vault_id,folder,path) VALUES (?1,1,?2)",
        params![vault_id, folder],
    )
    .map_err(error)?;
    Ok(())
}

/// Withdraws a [`request`] that nothing came of.
pub(crate) fn cancel(conn: &Connection, vault_id: &str, folder: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM purge_queue WHERE vault_id=?1 AND folder=1 AND path=?2",
        params![vault_id, folder],
    )
    .map_err(error)?;
    Ok(())
}

/// What [`hide`] took out of view.
#[derive(Default)]
pub(crate) struct Hidden {
    pub notes: Vec<String>,
    pub folders: Vec<String>,
}

/// The paths of the notes below `folder`, with or without a `notes` row.
fn notes_below(conn: &Connection, folder: &str) -> Result<Vec<String>, String> {
    let base = folder.trim_end_matches(['/', '\\']);
    let sep = if base.contains('\\') { '\\' } else { '/' };
    let prefix = format!("{base}{sep}");
    let upper = vault_tree::prefix_upper_bound(&prefix);
    let mut stmt = conn
        .prepare(
            "SELECT id FROM notes WHERE id >= ?1 AND id < ?2
             UNION
             SELECT path FROM knowledge_notes WHERE deleted=0 AND path >= ?1 AND path < ?2",
        )
        .map_err(error)?;
    let paths = stmt
        .query_map(params![prefix, upper], |r| r.get(0))
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    Ok(paths)
}

/// Turns cascades off for as long as it lives: [`hide`] drops the `notes` rows
/// and leaves what hangs from them to [`drain`].
struct NoCascade<'a>(&'a Connection);

impl<'a> NoCascade<'a> {
    fn new(conn: &'a Connection) -> Result<Self, String> {
        conn.execute_batch("PRAGMA foreign_keys=OFF").map_err(error)?;
        Ok(Self(conn))
    }
}

impl Drop for NoCascade<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.0.execute_batch("PRAGMA foreign_keys=ON") {
            log::error!("could not restore foreign keys: {e}");
        }
    }
}

const LISTED: &str = "(SELECT value FROM json_each(?1))";

fn hide_batch(conn: &Connection, vault_id: &str, paths: &str) -> Result<(), String> {
    let vaults: Vec<String> = {
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT DISTINCT vault_id FROM knowledge_notes WHERE path IN {LISTED} AND deleted=0"
            ))
            .map_err(error)?;
        let rows = stmt.query_map([paths], |r| r.get(0)).map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    for vault in &vaults {
        knowledge::bump_vault_revision(conn, vault)?;
    }
    crate::topics::mark_selected(conn, "SELECT value FROM json_each(?1)", [paths]);
    let run = |sql: String| -> Result<(), String> {
        conn.prepare_cached(&sql)
            .and_then(|mut stmt| stmt.execute([paths]))
            .map(|_| ())
            .map_err(error)
    };
    run(format!(
        "INSERT INTO knowledge_events(vault_id,kind,entity_id)
         SELECT vault_id,'note_deleted',id FROM knowledge_notes WHERE path IN {LISTED} AND deleted=0"
    ))?;
    run(format!(
        "UPDATE knowledge_notes SET deleted=1,revision=revision+1,updated_at=unixepoch()
         WHERE path IN {LISTED} AND deleted=0"
    ))?;
    for (table, column) in [
        ("links", "source"),
        ("links", "target"),
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("resolved_graph_edges", "source"),
        ("resolved_graph_edges", "target"),
        ("denied_links", "note_path"),
        ("tags", "note_id"),
        ("aliases", "note_id"),
        ("notes", "id"),
    ] {
        run(format!("DELETE FROM {table} WHERE {column} IN {LISTED}"))?;
    }
    conn.prepare_cached(&format!(
        "DELETE FROM graph_node_degree WHERE vault_id=?2 AND note_id IN {LISTED}"
    ))
    .and_then(|mut stmt| stmt.execute(params![paths, vault_id]))
    .map_err(error)?;
    conn.prepare_cached(
        "INSERT OR IGNORE INTO purge_queue(vault_id,folder,path)
         SELECT ?2,0,value FROM json_each(?1)",
    )
    .and_then(|mut stmt| stmt.execute(params![paths, vault_id]))
    .map_err(error)?;
    db::bump_tag_generation(conn)?;
    Ok(())
}

/// Fails while the vault's own folder is not there (a drive unplugged, a share
/// down): every file would then seem deleted.
fn check_vault_there(root: &Path) -> Result<(), String> {
    if !root.is_dir() {
        return Err("The vault folder is not available".into());
    }
    Ok(())
}

/// Takes the notes under a requested `folder` whose files are gone out of view,
/// and with `folder_rows` (the vault's key and the folder's relative path) the
/// folder itself, if that is gone too.
pub(crate) fn hide(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    folder: &str,
    folder_rows: Option<(&str, &str)>,
    is_gone: &dyn Fn(&str) -> bool,
) -> Result<Hidden, String> {
    let mut hidden = Hidden::default();
    hide_into(conn, vault_id, root, folder, folder_rows, is_gone, &mut hidden)?;
    Ok(hidden)
}

/// [`hide`] that adds to `hidden` as each batch is committed, so that what a
/// try took out of view is known also when it fails later.
fn hide_into(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    folder: &str,
    folder_rows: Option<(&str, &str)>,
    is_gone: &dyn Fn(&str) -> bool,
    hidden: &mut Hidden,
) -> Result<(), String> {
    let mut folder_rows = folder_rows.filter(|_| is_gone(folder));
    let paths = notes_below(conn, folder)?;
    let _no_cascade = NoCascade::new(conn)?;
    let mut next = 0;
    let mut held = Duration::ZERO;
    let mut size = HIDE_STEP;
    while next < paths.len() || folder_rows.is_some() {
        if held >= HIDE_HELD_BEFORE_PAUSE {
            std::thread::sleep(STEP_PAUSE);
            held = Duration::ZERO;
        }
        let _mutation = knowledge::operations::lock_writable(conn)?;
        let started = Instant::now();
        // Also when there is no note to look at, before the folder's rows go.
        check_vault_there(root)?;
        let tx = db::begin_immediate(conn)?;
        let mut folders = Vec::new();
        if let Some((root_key, folder_rel)) = folder_rows.take() {
            folders = vault_tree::remove_folder_rows(&tx, root_key, folder_rel)?;
        }
        let first = next;
        let mut taken: Vec<String> = Vec::new();
        while next < paths.len() && next - first < HIDE_BATCH {
            let end = paths.len().min(next + size).min(first + HIDE_BATCH);
            let step = &paths[next..end];
            next += step.len();
            let step_started = Instant::now();
            let gone: Vec<&String> = step.iter().filter(|path| is_gone(path)).collect();
            // Asked after the files were looked for, which would all be
            // missing had the vault gone.
            check_vault_there(root)?;
            if !gone.is_empty() {
                let json = serde_json::to_string(&gone).map_err(|e| e.to_string())?;
                hide_batch(&tx, vault_id, &json)?;
                taken.extend(gone.into_iter().cloned());
            }
            // About a quarter of the budget a step, at this pace.
            let pace = (HOLD_BUDGET / 4).as_micros() / step_started.elapsed().as_micros().max(1);
            size = (size * pace.min(2) as usize).clamp(HIDE_STEP, HIDE_STEP_MAX);
            if started.elapsed() >= HOLD_BUDGET {
                break;
            }
        }
        tx.commit().map_err(error)?;
        hidden.notes.extend(taken);
        hidden.folders.extend(folders);
        held += started.elapsed();
    }
    cancel(conn, vault_id, folder)?;
    db::note_graph_changed();
    Ok(())
}

fn drain_batch(conn: &Connection, vault_id: &str, paths: &str) -> Result<(), String> {
    // A new note at the same path owns what is stored under it now.
    let dead: Vec<String> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT value FROM json_each(?1)
                 WHERE NOT EXISTS(SELECT 1 FROM notes WHERE id=value)",
            )
            .map_err(error)?;
        let rows = stmt.query_map([paths], |r| r.get(0)).map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    let dead = serde_json::to_string(&dead).map_err(|e| e.to_string())?;
    // `hide` removed these notes' tags; any written since are counted out here.
    crate::topics::mark_selected(
        conn,
        "SELECT note_id FROM tags WHERE note_id IN (SELECT value FROM json_each(?1))",
        [&dead],
    );
    for table in [
        "block_embeddings",
        "embeddings",
        "note_embeddings",
        "block_vectors_i8",
        "tags",
        "aliases",
    ] {
        if !knowledge::table_exists(conn, table) {
            continue;
        }
        conn.prepare_cached(&format!("DELETE FROM {table} WHERE note_id IN {LISTED}"))
            .and_then(|mut stmt| stmt.execute([&dead]))
            .map_err(error)?;
    }
    // Only rows still marked deleted: a note saved there again is live.
    let notes: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT id,path FROM knowledge_notes WHERE path IN {LISTED} AND deleted<>0"
            ))
            .map_err(error)?;
        let rows = stmt
            .query_map([&dead], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    for (id, path) in &notes {
        knowledge::delete_note_fts_rows(conn, id)?;
        knowledge::delete_note_edges(conn, id, path)?;
        for sql in [
            "DELETE FROM block_vectors_i8 WHERE note_id=?1",
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1",
        ] {
            conn.prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute([id]))
                .map_err(error)?;
        }
        conn.prepare_cached("DELETE FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2")
            .and_then(|mut stmt| stmt.execute(params![vault_id, id]))
            .map_err(error)?;
    }
    conn.prepare_cached(&format!(
        "DELETE FROM purge_queue WHERE vault_id=?2 AND folder=0 AND path IN {LISTED}"
    ))
    .and_then(|mut stmt| stmt.execute(params![paths, vault_id]))
    .map_err(error)?;
    Ok(())
}

/// Removes the next batch of queued heavy rows. False when none is left.
pub(crate) fn drain_step(conn: &Connection, vault_id: &str) -> Result<bool, String> {
    let _mutation = knowledge::operations::lock_writable(conn)?;
    let started = Instant::now();
    let tx = db::begin_immediate(conn)?;
    let paths: Vec<String> = {
        let mut stmt = tx
            .prepare_cached(
                "SELECT path FROM purge_queue WHERE vault_id=?1 AND folder=0
                 ORDER BY path LIMIT ?2",
            )
            .map_err(error)?;
        let rows = stmt
            .query_map(params![vault_id, PURGE_BATCH as i64], |r| r.get(0))
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    if paths.is_empty() {
        return Ok(false);
    }
    // What is left out stays queued.
    for step in paths.chunks(PURGE_STEP) {
        let json = serde_json::to_string(step).map_err(|e| e.to_string())?;
        drain_batch(&tx, vault_id, &json)?;
        if started.elapsed() >= HOLD_BUDGET {
            break;
        }
    }
    tx.commit().map_err(error)?;
    Ok(true)
}

pub(crate) fn drain(conn: &Connection, vault_id: &str) -> Result<(), String> {
    static DRAINING: Mutex<()> = Mutex::new(());
    let _one = DRAINING.lock().unwrap_or_else(|e| e.into_inner());
    while drain_step(conn, vault_id)? {
        // The mutex has no order and SQLite's busy handler only looks now and
        // then: without a gap neither gets in.
        std::thread::sleep(STEP_PAUSE);
    }
    db::note_graph_changed();
    Ok(())
}

/// Finishes what was requested for a vault: folders first, then heavy rows.
/// Returns what left view. Nothing is done, and the requests are kept, while
/// the vault is not there.
pub(crate) fn finish(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    physical: &dyn Fn(&str) -> PathBuf,
) -> Result<Hidden, String> {
    let mut done = Hidden::default();
    finish_into(conn, vault_id, root, physical, &mut done)?;
    Ok(done)
}

fn finish_into(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    physical: &dyn Fn(&str) -> PathBuf,
    done: &mut Hidden,
) -> Result<(), String> {
    if !root.is_dir() {
        return Ok(());
    }
    let folders: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT path FROM purge_queue WHERE vault_id=?1 AND folder=1")
            .map_err(error)?;
        let rows = stmt.query_map([vault_id], |r| r.get(0)).map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    let root_key = vault_tree::vault_root_key(root);
    for folder in folders {
        let rel = vault_tree::relative_slashes(root, Path::new(&folder));
        hide_into(
            conn,
            vault_id,
            root,
            &folder,
            rel.as_deref().map(|rel| (root_key.as_str(), rel)),
            &|path| !physical(path).exists(),
            done,
        )?;
        // Also when the command took the folder's rows but failed later, and
        // so never said that it is gone.
        if let Some(rel) = rel {
            if !physical(&folder).exists() && !done.folders.contains(&rel) {
                done.folders.push(rel);
            }
        }
    }
    drain(conn, vault_id)
}

/// [`finish`] that waits out a busy database for as long as it is wanted.
/// Returns what left view over all tries, also when it gave up.
fn finish_retrying(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    physical: &dyn Fn(&str) -> PathBuf,
    keep_going: &dyn Fn() -> bool,
) -> (Hidden, Result<(), String>) {
    let mut done = Hidden::default();
    let result = db::retry_busy(keep_going, || {
        finish_into(conn, vault_id, root, physical, &mut done)
    });
    (done, result)
}

/// Whether anything is queued for the vault.
fn queued(conn: &Connection, vault_id: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT 1 FROM purge_queue WHERE vault_id=?1 LIMIT 1",
        [vault_id],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
    .map_err(error)
}

/// Runs [`finish`] on a thread of its own, if there is anything to do.
pub(crate) fn finish_behind(
    app: &tauri::AppHandle,
    conn: &Connection,
    scope: &knowledge::Scope,
) -> Result<(), String> {
    // Also when the database is too busy to say: the thread waits for it.
    if matches!(queued(conn, &scope.vault_id), Ok(false)) {
        return Ok(());
    }
    let (app, scope) = (app.clone(), scope.clone());
    std::thread::spawn(move || {
        let router = crate::relocation::router_from_app(&app);
        // Another vault opened: this one is finished when it is opened again.
        let wanted = || knowledge::current(&app).is_ok_and(|s| s.vault_id == scope.vault_id);
        let done = db::retry_busy(&wanted, || db::init_db(&app)).and_then(|conn| {
            let physical = |path: &str| {
                router.resolve_physical_for_read(&scope.root, Path::new(path))
            };
            let (hidden, result) =
                finish_retrying(&conn, &scope.vault_id, &scope.root, &physical, &wanted);
            // The command that asked may have failed before it could say.
            if !hidden.notes.is_empty() || !hidden.folders.is_empty() {
                let mut draft = vault_tree::VaultTreeDeltaDraft::new("deleted");
                draft.removed_paths = hidden.notes;
                draft.removed_folders = hidden.folders;
                vault_tree::emit_delta_best_effort(
                    &app,
                    Some(&conn),
                    &scope.root,
                    &vault_tree::vault_root_key(&scope.root),
                    draft,
                );
            }
            // Links to what went are to be resolved again.
            crate::resolver::resume_edge_maintenance(&app);
            result
        });
        if let Err(e) = done {
            log::warn!("a deleted folder is still to be cleared: {e}");
        }
    });
    Ok(())
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;

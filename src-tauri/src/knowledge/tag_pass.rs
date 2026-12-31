//! The one-time pass that brings the tags and aliases of a vault written by an
//! older build up to what the files say.
//!
//! Files are read and parsed without the mutation lock. The lock is taken only
//! for notes whose stored rows differ, and each one is checked again under it,
//! so that a newer save is never overwritten. The place reached is kept in
//! `maintenance_state`. A vault this build indexed from nothing is stamped by
//! its first index and never gets here.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::{params, Connection, OptionalExtension};
use tauri::Manager;

use super::{operations, table_exists, KnowledgeRuntime, Scope};

/// `maintenance_state` task holding the place the pass has reached: the state
/// is the phase, the cursor the last note id of it that is done.
const TASK: &str = "tag_pass";
/// `maintenance_state` task of a first index that started with no rows of the
/// vault at all, so that everything in it is written by that index.
const FROM_NOTHING_TASK: &str = "tags_by_index";
const NOTES: &str = "notes";
const ORPHANS: &str = "orphans";

/// Time for reading files in one chunk, without the mutation lock.
const READ_BUDGET: Duration = Duration::from_millis(100);
/// Time for one hold of the mutation lock.
const WRITE_BUDGET: Duration = Duration::from_millis(40);
/// Between chunks, so that other writers and `try_lock` callers get in.
const PAUSE: Duration = Duration::from_millis(30);
/// Notes, and tag rows, looked at in one chunk at most.
const NOTES_PAGE: usize = 200;
const ORPHANS_PAGE: usize = 2000;
/// How often the place reached is written down.
const SAVE_EVERY: Duration = Duration::from_secs(2);
const FIRST_INDEX_WAIT: Duration = Duration::from_millis(500);
/// How long a statement of the pass waits for the database. Short: the pass
/// waits between tries instead, where it can see that it is no longer wanted,
/// and does not keep the mutation lock meanwhile.
const BUSY_TIMEOUT: Duration = Duration::from_millis(500);
/// Tries after an error that is not a busy database, before the pass gives up.
const ERROR_TRIES: u32 = 3;

/// Runs the pass on its own thread, once per vault at a time. It reads every
/// note of the vault, so it must not delay opening it.
pub(crate) fn start(app: &tauri::AppHandle, scope: &Scope) {
    static RUNNING: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    let running = RUNNING.get_or_init(Default::default);
    if !running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(scope.vault_id.clone())
    {
        return;
    }
    let app = app.clone();
    let scope = scope.clone();
    std::thread::spawn(move || {
        let wanted = || app.state::<KnowledgeRuntime>().scope_for(&scope.root).is_ok();
        let result = crate::db::retry_busy(&wanted, || {
            let conn = crate::db::init_db(&app)?;
            conn.busy_timeout(BUSY_TIMEOUT).map_err(|e| e.to_string())?;
            Ok(conn)
        })
        .and_then(|conn| reconcile_legacy_tags(&conn, &scope.vault_id, wanted));
        if let Err(error) = result {
            log::warn!("legacy tag reconcile: {error}");
        }
        running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&scope.vault_id);
    });
}

/// Legacy vaults are tag-reconciled once; the per-vault stamp is only written
/// after a complete pass, so an interrupted one goes on next time.
pub(crate) fn reconcile_legacy_tags(
    conn: &Connection,
    vault_id: &str,
    keep_going: impl Fn() -> bool,
) -> Result<(), String> {
    if let Outcome::Done(_) = run(conn, vault_id, &keep_going)? {
        crate::db::retry_busy(&keep_going, || stamp(conn, vault_id))?;
    }
    Ok(())
}

/// The whole pass in one call, without the stamp.
#[cfg(test)]
pub(crate) fn reconcile_tags(conn: &Connection, vault_id: &str) -> Result<usize, String> {
    Ok(match run(conn, vault_id, &|| true)? {
        Outcome::Done(written) => written,
        _ => 0,
    })
}

fn stamp(conn: &Connection, vault_id: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE knowledge_vaults SET tags_reconciled_v1=1 WHERE id=?1",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn stamped(conn: &Connection, vault_id: &str) -> bool {
    conn.query_row(
        "SELECT tags_reconciled_v1 FROM knowledge_vaults WHERE id=?1",
        [vault_id],
        |r| r.get::<_, i64>(0),
    )
    .map_or(false, |value| value != 0)
}

/// Called when a first index starts, before it writes anything.
pub(crate) fn first_index_started(conn: &Connection, vault_id: &str) -> Result<(), String> {
    let Some((lower, upper)) = note_range(conn, vault_id)? else {
        return Ok(());
    };
    // A resumed first index finds its own rows and leaves the marker as it is.
    conn.execute(
        "INSERT OR IGNORE INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         SELECT ?1,?2,'running',NULL,unixepoch()
         WHERE NOT EXISTS(SELECT 1 FROM knowledge_notes WHERE vault_id=?1)
           AND NOT EXISTS(SELECT 1 FROM notes WHERE id >= ?3 AND id < ?4)
           AND NOT EXISTS(SELECT 1 FROM tags WHERE note_id >= ?3 AND note_id < ?4)",
        params![vault_id, FROM_NOTHING_TASK, lower, upper],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Called when a first index completes: a vault it wrote from nothing does not
/// need the pass, unless another build wrote to it in between.
pub(crate) fn first_index_finished(conn: &Connection, vault_id: &str) -> Result<(), String> {
    super::note_foreign_writes(conn, vault_id, false)?;
    let tx = crate::db::begin_immediate(conn)?;
    let from_nothing = tx
        .execute(
            "DELETE FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![vault_id, FROM_NOTHING_TASK],
        )
        .map_err(|e| e.to_string())?
        > 0;
    if from_nothing {
        stamp(&tx, vault_id)?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Called when another build has written to the vault: what was done or
/// vouched for before no longer holds.
pub(crate) fn forget(conn: &Connection, vault_id: &str) -> Result<(), String> {
    conn.prepare_cached(
        "DELETE FROM maintenance_state WHERE vault_id=?1 AND task IN (?2,?3)
         AND EXISTS(SELECT 1 FROM knowledge_vaults WHERE id=?1 AND revision>0)",
    )
    .map_err(|e| e.to_string())?
    .execute(params![vault_id, TASK, FROM_NOTHING_TASK])
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn note_range(conn: &Connection, vault_id: &str) -> Result<Option<(String, String)>, String> {
    let root: Option<String> = conn
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(root.map(|root| {
        let prefix = crate::vault_tree::vault_path_prefix(&root);
        let upper = crate::vault_tree::prefix_upper_bound(&prefix);
        (prefix, upper)
    }))
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// `keep_going` said no; the place reached is written down.
    Stopped,
    /// The vault has no rows yet, so there is nothing to vouch for either.
    Empty,
    /// Notes and tags that were written again.
    Done(usize),
}

#[derive(Clone, PartialEq)]
struct Place {
    phase: &'static str,
    after: String,
}

impl Place {
    fn start() -> Self {
        Place {
            phase: NOTES,
            after: String::new(),
        }
    }
}

fn load(conn: &Connection, vault_id: &str) -> Result<Option<Place>, String> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT state,cursor FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![vault_id, TASK],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(row.map(|(phase, after)| Place {
        phase: if phase == ORPHANS { ORPHANS } else { NOTES },
        after: after.unwrap_or_default(),
    }))
}

/// `false` when the row written before is gone: another build wrote to the
/// vault, and the pass starts again.
fn save(
    conn: &Connection,
    vault_id: &str,
    place: &Place,
    written_before: bool,
) -> Result<bool, String> {
    let sql = if written_before {
        "UPDATE maintenance_state SET state=?3,cursor=?4,updated_at=unixepoch()
         WHERE vault_id=?1 AND task=?2"
    } else {
        "INSERT OR REPLACE INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES (?1,?2,?3,?4,unixepoch())"
    };
    let changed = conn
        .execute(sql, params![vault_id, TASK, place.phase, place.after])
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

/// Where the pass is, kept in memory from try to try.
struct Pass {
    range: (String, String),
    /// `None` until read from the row, or after an error.
    place: Option<Place>,
    /// The row of the place has been written.
    saved: bool,
    saved_at: Instant,
    written: usize,
}

/// Runs the pass to its end. A busy database only delays it: it goes on from
/// the place in memory. After another error it goes on from the place written
/// down, a few times.
fn run(
    conn: &Connection,
    vault_id: &str,
    keep_going: &dyn Fn() -> bool,
) -> Result<Outcome, String> {
    if !table_exists(conn, "tags") || !table_exists(conn, "notes") {
        return Ok(Outcome::Done(0));
    }
    let Some(range) = crate::db::retry_busy(keep_going, || note_range(conn, vault_id))? else {
        return Ok(Outcome::Done(0));
    };
    let mut pass = Pass {
        range,
        place: None,
        saved: false,
        saved_at: Instant::now(),
        written: 0,
    };
    let mut backoff = crate::db::Backoff::new();
    let mut errors = 0;
    loop {
        match pass.advance(conn, vault_id, keep_going) {
            Ok(Some(outcome)) => return Ok(outcome),
            Ok(None) => {
                backoff.reset();
                errors = 0;
                std::thread::sleep(PAUSE);
            }
            Err(error) => {
                if !crate::db::is_busy(&error) {
                    errors += 1;
                    if errors > ERROR_TRIES {
                        return Err(error);
                    }
                    pass.place = None;
                }
                log::warn!("legacy tag reconcile waits: {error}");
                if !backoff.wait(keep_going) {
                    // Best effort: without it the next pass starts further back.
                    pass.write_down(conn, vault_id).ok();
                    return Ok(Outcome::Stopped);
                }
            }
        }
    }
}

impl Pass {
    fn write_down(&mut self, conn: &Connection, vault_id: &str) -> Result<(), String> {
        let Some(place) = &self.place else {
            return Ok(());
        };
        if *place == Place::start() && !self.saved {
            return Ok(());
        }
        if save(conn, vault_id, place, self.saved)? {
            self.saved = true;
        } else {
            self.saved = false;
            self.place = Some(Place::start());
        }
        self.saved_at = Instant::now();
        Ok(())
    }

    /// One chunk. `None` while there is more to do. On an error the place stays
    /// where it was, so that nothing is left out.
    fn advance(
        &mut self,
        conn: &Connection,
        vault_id: &str,
        keep_going: &dyn Fn() -> bool,
    ) -> Result<Option<Outcome>, String> {
        if !keep_going() {
            self.write_down(conn, vault_id)?;
            return Ok(Some(Outcome::Stopped));
        }
        // A first index writes tags and aliases itself, and must not be slowed.
        let mut waited = false;
        while crate::vault_tree::first_index_pending(conn, vault_id) {
            std::thread::sleep(FIRST_INDEX_WAIT);
            waited = true;
            if !keep_going() {
                return Ok(Some(Outcome::Stopped));
            }
        }
        // The index that was waited for wrote the whole vault itself.
        if waited && stamped(conn, vault_id) {
            if self.saved {
                forget_place(conn, vault_id)?;
            }
            return Ok(Some(Outcome::Done(self.written)));
        }
        let place = match self.place.clone() {
            Some(place) => place,
            None => {
                let has_rows: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM knowledge_notes WHERE vault_id=?1)
                           OR EXISTS(SELECT 1 FROM tags WHERE note_id >= ?2 AND note_id < ?3)",
                        params![vault_id, self.range.0, self.range.1],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if !has_rows {
                    return Ok(Some(Outcome::Empty));
                }
                super::note_foreign_writes(conn, vault_id, false)?;
                let stored = load(conn, vault_id)?;
                self.saved = stored.is_some();
                let place = stored.unwrap_or_else(Place::start);
                self.place = Some(place.clone());
                place
            }
        };
        let next = if place.phase == NOTES {
            self.notes(conn, vault_id, &place.after)?
        } else {
            match drop_orphans(conn, &self.range, &place.after)? {
                Some((count, after)) => {
                    self.written += count;
                    Place {
                        phase: ORPHANS,
                        after,
                    }
                }
                None => return self.finish(conn, vault_id),
            }
        };
        self.place = Some(next);
        if self.saved_at.elapsed() >= save_every() {
            self.write_down(conn, vault_id)?;
        }
        Ok(None)
    }

    /// Writes what differs among the notes after `after` and returns the place
    /// reached.
    fn notes(&mut self, conn: &Connection, vault_id: &str, after: &str) -> Result<Place, String> {
        let chunk = read_chunk(conn, vault_id, after)?;
        let Some(mut reached) = chunk.last else {
            return Ok(Place {
                phase: ORPHANS,
                after: String::new(),
            });
        };
        let mut stale = chunk.stale.as_slice();
        while !stale.is_empty() {
            let hold = write_chunk(conn, stale)?;
            self.written += hold.done;
            if let Some(before) = hold.changed_at {
                // Read again from the note that changed.
                reached = before;
                break;
            }
            stale = &stale[hold.done..];
            if !stale.is_empty() {
                std::thread::sleep(PAUSE);
            }
        }
        Ok(Place {
            phase: NOTES,
            after: reached,
        })
    }

    fn finish(&mut self, conn: &Connection, vault_id: &str) -> Result<Option<Outcome>, String> {
        // Another build may have written behind the place reached.
        let foreign = super::note_foreign_writes(conn, vault_id, false)?;
        if foreign || (self.saved && load(conn, vault_id)?.is_none()) {
            self.saved = false;
            self.place = Some(Place::start());
            return Ok(None);
        }
        if self.saved {
            forget_place(conn, vault_id)?;
        }
        Ok(Some(Outcome::Done(self.written)))
    }
}

fn forget_place(conn: &Connection, vault_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM maintenance_state WHERE vault_id=?1 AND task=?2",
        params![vault_id, TASK],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Length and modification time, to tell whether a file is still the one read.
type FileStamp = (u64, Option<SystemTime>);

fn file_stamp(path: &str) -> Option<FileStamp> {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}

/// A note whose stored rows differ from its file.
struct Stale {
    id: String,
    path: String,
    revision: i64,
    stamp: FileStamp,
    content: String,
    /// The id before this one, where the pass goes on if it is not written.
    before: String,
}

struct Chunk {
    stale: Vec<Stale>,
    /// The last note looked at; `None` when there was none left.
    last: Option<String>,
}

#[cfg(test)]
thread_local! {
    static HOLDS_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static FILES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// For tests that count writes: a slow run must not add position saves.
    static SAVE_INTERVAL: std::cell::Cell<Duration> = const { std::cell::Cell::new(SAVE_EVERY) };
}

#[cfg(not(test))]
fn save_every() -> Duration {
    SAVE_EVERY
}

#[cfg(test)]
fn save_every() -> Duration {
    SAVE_INTERVAL.with(std::cell::Cell::get)
}

/// The mutation lock as this pass holds it.
struct Locked(#[allow(dead_code)] MutexGuard<'static, ()>);

fn lock(conn: &Connection) -> Result<Locked, String> {
    let guard = operations::lock_writable(conn)?;
    #[cfg(test)]
    HOLDS_LOCK.with(|held| held.set(true));
    Ok(Locked(guard))
}

#[cfg(test)]
impl Drop for Locked {
    fn drop(&mut self) {
        HOLDS_LOCK.with(|held| held.set(false));
    }
}

fn read_note(path: &str) -> Option<String> {
    #[cfg(test)]
    {
        assert!(
            !HOLDS_LOCK.with(|held| held.get()),
            "a file was read under the mutation lock"
        );
        FILES_READ.with(|count| count.set(count.get() + 1));
    }
    std::fs::read_to_string(path).ok()
}

/// Reads the next notes after `after` and keeps those whose rows differ.
/// Takes no lock and writes nothing.
fn read_chunk(conn: &Connection, vault_id: &str, after: &str) -> Result<Chunk, String> {
    let started = Instant::now();
    // Row order: notes keep their row when moved, and it follows the order in
    // which they were indexed. `+` keeps SQLite from sorting the whole vault.
    let rows: Vec<(String, String, i64)> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT id,path,revision FROM knowledge_notes
                 WHERE rowid > COALESCE((SELECT rowid FROM knowledge_notes WHERE id=?2),0)
                   AND +vault_id=?1 AND +deleted=0
                 ORDER BY rowid LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, after, NOTES_PAGE as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    let mut chunk = Chunk {
        stale: Vec::new(),
        last: None,
    };
    let mut before = after.to_string();
    for (id, path, revision) in rows {
        // The stamp is taken first: a write during the read changes it.
        if let Some(stamp) = file_stamp(&path) {
            if let Some(content) = read_note(&path) {
                if differs(conn, &path, &content)? {
                    chunk.stale.push(Stale {
                        id: id.clone(),
                        path,
                        revision,
                        stamp,
                        content,
                        before: before.clone(),
                    });
                }
            }
        }
        before = id.clone();
        chunk.last = Some(id);
        if started.elapsed() >= READ_BUDGET {
            break;
        }
    }
    Ok(chunk)
}

fn title_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

fn has_note_row(conn: &Connection, path: &str) -> Result<bool, String> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)")
        .and_then(|mut stmt| stmt.query_row([path], |r| r.get(0)))
        .map_err(|e| e.to_string())
}

fn aliases_match(conn: &Connection, path: &str, aliases: &[String]) -> Result<bool, String> {
    let mut stmt = conn
        .prepare_cached("SELECT alias FROM aliases WHERE note_id=?1")
        .map_err(|e| e.to_string())?;
    let mut stored = stmt
        .query_map([path], |r| r.get::<_, String>(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    let mut wanted: Vec<&str> = aliases
        .iter()
        .map(|alias| alias.trim())
        .filter(|alias| !alias.is_empty())
        .collect();
    stored.sort();
    wanted.sort();
    Ok(stored == wanted)
}

fn differs(conn: &Connection, path: &str, content: &str) -> Result<bool, String> {
    Ok(!has_note_row(conn, path)?
        || !aliases_match(conn, path, &crate::note_properties::list(content, "aliases"))?
        || !crate::db::stored_tags_match(conn, path, &crate::db::note_tags(content))?)
}

fn unchanged_since_read(conn: &Connection, note: &Stale) -> Result<bool, String> {
    let row: Option<(String, i64, i64)> = conn
        .prepare_cached("SELECT path,revision,deleted FROM knowledge_notes WHERE id=?1")
        .map_err(|e| e.to_string())?
        .query_row([&note.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(row.is_some_and(|(path, revision, deleted)| {
        path == note.path && revision == note.revision && deleted == 0
    }) && file_stamp(&note.path) == Some(note.stamp))
}

fn write_note(conn: &Connection, note: &Stale) -> Result<(), String> {
    let aliases = crate::note_properties::list(&note.content, "aliases");
    if !has_note_row(conn, &note.path)? {
        crate::db::upsert_note_in_tx(
            conn,
            &note.path,
            &title_of(&note.path),
            &note.path,
            &aliases,
        )?;
    } else if !aliases_match(conn, &note.path, &aliases)? {
        crate::db::replace_aliases_in_tx(conn, &note.path, &aliases)?;
        crate::db::note_graph_changed();
    }
    // Marks the topic counts and moves the tag generation when tags change,
    // and refreshes the search metadata.
    crate::db::sync_note_tags_in_tx(conn, &note.path, &note.content)
}

/// What one hold of the mutation lock got through.
struct Hold {
    /// Notes dealt with, from the start of the list.
    done: usize,
    /// Set at a note that changed since it was read: the id before it.
    changed_at: Option<String>,
}

/// Writes notes of a chunk under one hold of the mutation lock, at least one
/// and no more than fit the time budget.
fn write_chunk(conn: &Connection, stale: &[Stale]) -> Result<Hold, String> {
    let _mutation = lock(conn)?;
    let started = Instant::now();
    let tx = crate::db::begin_immediate(conn)?;
    let mut hold = Hold {
        done: 0,
        changed_at: None,
    };
    for note in stale {
        if hold.done > 0 && started.elapsed() >= WRITE_BUDGET {
            break;
        }
        if !unchanged_since_read(&tx, note)? {
            hold.changed_at = Some(note.before.clone());
            break;
        }
        tx.execute_batch("SAVEPOINT tag_pass")
            .map_err(|e| e.to_string())?;
        match write_note(&tx, note) {
            Ok(()) => tx.execute_batch("RELEASE tag_pass"),
            Err(error) => {
                log::warn!("legacy tag reconcile of {}: {error}", note.path);
                tx.execute_batch("ROLLBACK TO tag_pass; RELEASE tag_pass")
            }
        }
        .map_err(|e| e.to_string())?;
        hold.done += 1;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(hold)
}

/// Deletes the tags of notes that have no row, a chunk after `after`. `None`
/// when no tag row is left to look at.
fn drop_orphans(
    conn: &Connection,
    (lower, upper): &(String, String),
    after: &str,
) -> Result<Option<(usize, String)>, String> {
    let from = if after.is_empty() { lower } else { after };
    let rows: Vec<(String, bool)> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT note_id, NOT EXISTS(SELECT 1 FROM notes n WHERE n.id=t.note_id)
                 FROM tags t WHERE note_id > ?1 AND note_id < ?2
                 ORDER BY note_id LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![from, upper, ORPHANS_PAGE as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    let Some((last, _)) = rows.last() else {
        return Ok(None);
    };
    let mut last = last.clone();
    let mut orphans: Vec<&String> = rows.iter().filter(|r| r.1).map(|r| &r.0).collect();
    orphans.dedup();
    if orphans.is_empty() {
        return Ok(Some((0, last)));
    }
    let _mutation = lock(conn)?;
    let started = Instant::now();
    let tx = crate::db::begin_immediate(conn)?;
    let mut removed = 0usize;
    for (index, id) in orphans.iter().enumerate() {
        if index > 0 && started.elapsed() >= WRITE_BUDGET {
            last = orphans[index - 1].clone();
            break;
        }
        // Checked again: the note may have come back.
        if has_note_row(&tx, id)? {
            continue;
        }
        crate::topics::mark(&tx, id);
        removed += tx
            .prepare_cached("DELETE FROM tags WHERE note_id=?1")
            .and_then(|mut stmt| stmt.execute([id]))
            .map_err(|e| e.to_string())?;
    }
    if removed > 0 {
        crate::db::bump_tag_generation(&tx)?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(Some((removed, last)))
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::PathBuf;

    struct Vault {
        _dir: tempfile::TempDir,
        root: PathBuf,
        database: crate::db::Database,
        scope: Scope,
    }

    impl Vault {
        /// `notes` notes, each with a tag and an alias of its own, not indexed.
        fn new(notes: usize) -> Self {
            Self::in_database(notes, None)
        }

        /// The database is a file in the vault folder, so that a second
        /// connection can hold it.
        fn on_disk(notes: usize) -> Self {
            Self::in_database(notes, Some(".test.sqlite"))
        }

        fn lock_database(&self) -> Connection {
            let other = Connection::open(self.root.join(".test.sqlite")).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            self.conn()
                .busy_timeout(Duration::from_millis(20))
                .unwrap();
            other
        }

        fn in_database(notes: usize, file: Option<&str>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
            for i in 0..notes {
                std::fs::write(root.join(format!("n{i:04}.md")), text(i)).unwrap();
            }
            let database = match file {
                Some(file) => crate::db::Database::open(root.join(file)).unwrap(),
                None => crate::db::Database::open(":memory:").unwrap(),
            };
            let scope = Scope {
                vault_id: super::super::vault(&database.conn, &root).unwrap(),
                root: root.clone(),
                generation: "g".into(),
            };
            Vault {
                _dir: dir,
                root,
                database,
                scope,
            }
        }

        fn conn(&self) -> &Connection {
            &self.database.conn
        }

        fn index(&self) {
            crate::engine::indexer::index_vault_with_conn(
                &self.root,
                self.conn(),
                &self.scope,
                None,
            )
            .unwrap();
        }

        /// Indexed, with the rows an older build would have left behind.
        fn legacy(notes: usize) -> Self {
            let vault = Vault::new(notes);
            vault.index();
            vault.set_stamp(0);
            vault
        }

        fn set_stamp(&self, value: i64) {
            self.conn()
                .execute("UPDATE knowledge_vaults SET tags_reconciled_v1=?1", [value])
                .unwrap();
        }

        fn number(&self, sql: &str) -> i64 {
            self.conn().query_row(sql, [], |r| r.get(0)).unwrap()
        }

        fn path(&self, note: usize) -> String {
            crate::path_util::path_id(&self.root.join(format!("n{note:04}.md")))
        }

        fn tags(&self, path: &str) -> Vec<String> {
            self.conn()
                .prepare("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name")
                .unwrap()
                .query_map([path], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }

        fn rows(&self) -> Vec<String> {
            self.conn()
                .prepare(
                    "SELECT quote(note_id)||quote(tag_name) FROM tags
                     UNION ALL SELECT quote(note_id)||quote(alias) FROM aliases ORDER BY 1",
                )
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }

        /// Note paths in the order the pass takes them: the order they were
        /// indexed in, which parallel readers do not keep by name.
        fn order(&self) -> Vec<String> {
            self.conn()
                .prepare("SELECT path FROM knowledge_notes ORDER BY rowid")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }

        /// What the app does when a note is saved.
        fn save(&self, path: &str, content: &str) {
            std::fs::write(path, content).unwrap();
            super::super::sync(self.conn(), &self.scope.vault_id, path, content).unwrap();
        }
    }

    fn text(i: usize) -> String {
        format!("---\naliases: [other {i}]\n---\nbody @tag{i:04}\n")
    }

    /// Lets the pass do `chunks` chunks, then stops it.
    fn stop_after(chunks: usize) -> impl Fn() -> bool {
        let left = Cell::new(chunks);
        move || {
            let go = left.get() > 0;
            left.set(left.get().saturating_sub(1));
            go
        }
    }

    fn files_read() -> usize {
        FILES_READ.with(|count| count.replace(0))
    }

    /// `read_note` panics if this thread holds the mutation lock.
    #[test]
    fn no_file_is_read_while_the_mutation_lock_is_held() {
        let vault = Vault::legacy(450);
        let indexed = vault.rows();
        vault.conn().execute_batch("DELETE FROM tags; DELETE FROM aliases").unwrap();
        files_read();
        let written = reconcile_tags(vault.conn(), &vault.scope.vault_id).unwrap();
        assert_eq!(written, 450);
        assert_eq!(files_read(), 450);
        assert_eq!(vault.rows(), indexed);
    }

    #[test]
    fn an_unchanged_vault_is_not_written_to() {
        SAVE_INTERVAL.with(|every| every.set(Duration::MAX));
        let vault = Vault::legacy(450);
        let changes = || vault.number("SELECT total_changes()");
        let before = changes();
        assert_eq!(reconcile_tags(vault.conn(), &vault.scope.vault_id).unwrap(), 0);
        assert_eq!(changes(), before);
        // The stamp is the only row the whole pass writes.
        reconcile_legacy_tags(vault.conn(), &vault.scope.vault_id, || true).unwrap();
        assert_eq!(changes(), before + 1);
    }

    #[test]
    fn real_changes_are_told_to_readers() {
        let vault = Vault::legacy(3);
        let generation = || {
            vault.number(
                "SELECT CAST(cursor AS INTEGER) FROM maintenance_state WHERE task='tag_generation'",
            )
        };
        vault
            .conn()
            .execute("UPDATE tags SET tag_name='old' WHERE note_id=?1", [vault.path(1)])
            .unwrap();
        vault
            .conn()
            .execute("DELETE FROM aliases WHERE note_id=?1", [vault.path(2)])
            .unwrap();
        let before = generation();
        assert_eq!(reconcile_tags(vault.conn(), &vault.scope.vault_id).unwrap(), 2);
        assert_eq!(vault.tags(&vault.path(1)), ["tag0001"]);
        assert_eq!(generation(), before + 1);
    }

    #[test]
    fn an_interrupted_pass_goes_on_where_it_stopped() {
        let vault = Vault::legacy(600);
        vault.conn().execute_batch("DELETE FROM tags").unwrap();
        let id = vault.scope.vault_id.clone();
        files_read();
        reconcile_legacy_tags(vault.conn(), &id, stop_after(1)).unwrap();
        let first = files_read();
        assert!(first > 0 && first < 600, "{first}");
        assert!(load(vault.conn(), &id).unwrap().is_some());
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 0);

        // Meanwhile a note not reached yet is moved, keeping its row, and one
        // already done is saved.
        let order = vault.order();
        let (first_done, old, moved) = (&order[0], order[599].clone(), vault.path(9999));

        std::fs::rename(&old, &moved).unwrap();
        vault
            .conn()
            .execute("UPDATE knowledge_notes SET path=?2 WHERE path=?1", [&old, &moved])
            .unwrap();
        vault.save(first_done, "@saved");
        let moved_tag = format!("tag{}", &old[old.len() - 7..old.len() - 3]);

        reconcile_legacy_tags(vault.conn(), &id, || true).unwrap();
        // A save can move nothing back: only the rest is read.
        assert_eq!(files_read(), 600 - first);
        assert_eq!(vault.tags(first_done), ["saved"]);
        assert_eq!(vault.tags(&moved), [moved_tag]);
        assert_eq!(vault.number("SELECT count(DISTINCT note_id) FROM tags WHERE tag_name LIKE 'tag%'"), 599);
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 1);
        assert!(load(vault.conn(), &id).unwrap().is_none());
    }

    #[test]
    fn a_write_by_another_build_starts_the_pass_again() {
        let vault = Vault::legacy(600);
        let id = vault.scope.vault_id.clone();
        reconcile_legacy_tags(vault.conn(), &id, stop_after(1)).unwrap();
        assert!(load(vault.conn(), &id).unwrap().is_some());
        let done = vault.order()[0].clone();
        // An older build moves the revision without stamping it, and leaves
        // tags of its own behind the place reached.
        vault
            .conn()
            .execute_batch("UPDATE knowledge_vaults SET revision=revision+1")
            .unwrap();
        vault
            .conn()
            .execute("UPDATE tags SET tag_name='polluted' WHERE note_id=?1", [&done])
            .unwrap();
        files_read();
        reconcile_legacy_tags(vault.conn(), &id, || true).unwrap();
        assert_eq!(files_read(), 600);
        assert_ne!(vault.tags(&done), ["polluted"]);
    }

    #[test]
    fn a_note_saved_between_read_and_write_keeps_the_newer_tags() {
        let vault = Vault::legacy(5);
        let conn = vault.conn();
        conn.execute_batch("DELETE FROM tags").unwrap();
        let chunk = read_chunk(conn, &vault.scope.vault_id, "").unwrap();
        assert_eq!(chunk.stale.len(), 5);
        // One saved by the app, one changed on disk and not yet seen.
        let order = vault.order();
        vault.save(&order[1], "@newer");
        std::fs::write(&order[3], "@external, longer than before").unwrap();
        let hold = write_chunk(conn, &chunk.stale).unwrap();
        assert_eq!(hold.done, 1);
        assert_eq!(hold.changed_at.as_deref(), Some(chunk.stale[1].before.as_str()));
        assert_eq!(vault.tags(&order[1]), ["newer"]);

        reconcile_tags(conn, &vault.scope.vault_id).unwrap();
        assert_eq!(vault.tags(&order[1]), ["newer"]);
        assert_eq!(vault.tags(&order[3]), ["external"]);
        assert_eq!(vault.number("SELECT count(*) FROM tags"), 5);
    }

    #[test]
    fn tags_of_notes_without_a_row_are_dropped_without_the_lock_for_the_rest() {
        let vault = Vault::legacy(5);
        let gone = vault.path(7000);
        vault
            .conn()
            .execute_batch("PRAGMA foreign_keys=OFF")
            .unwrap();
        vault
            .conn()
            .execute("INSERT INTO tags(note_id,tag_name) VALUES (?1,'a'),(?1,'b')", [&gone])
            .unwrap();
        reconcile_tags(vault.conn(), &vault.scope.vault_id).unwrap();
        assert!(vault.tags(&gone).is_empty());
        assert_eq!(vault.number("SELECT count(*) FROM tags"), 5);
    }

    #[test]
    fn a_freshly_indexed_vault_is_not_gone_through_again() {
        let vault = Vault::new(20);
        vault.index();
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 1);
        assert!(!super::super::prepare_activation(vault.conn(), vault.root.clone(), None)
            .unwrap()
            .1);
        assert_eq!(
            vault.number("SELECT count(*) FROM maintenance_state WHERE task IN ('tag_pass','tags_by_index')"),
            0
        );
    }

    /// A first index that was cut off, and what was written before it went on.
    fn resumed_first_index(before_resume: impl Fn(&Vault)) -> i64 {
        let vault = Vault::new(20);
        let id = vault.scope.vault_id.clone();
        crate::vault_tree::set_first_index_state(vault.conn(), &id, "running").unwrap();
        first_index_started(vault.conn(), &id).unwrap();
        vault.save(&vault.path(0), "@early");
        before_resume(&vault);
        vault.index();
        vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults")
    }

    #[test]
    fn a_first_index_that_was_cut_off_still_vouches_for_the_vault() {
        assert_eq!(resumed_first_index(|_| {}), 1);
    }

    #[test]
    fn rows_of_another_build_are_not_vouched_for_by_an_index() {
        // Written between the two halves of a first index.
        let after_foreign = resumed_first_index(|vault| {
            vault
                .conn()
                .execute_batch("UPDATE knowledge_vaults SET revision=revision+1")
                .unwrap();
        });
        assert_eq!(after_foreign, 0);
        // Written before the first index of this build.
        let vault = Vault::new(3);
        vault.save(&vault.path(0), "@theirs");
        vault.index();
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 0);
    }

    #[test]
    fn the_pass_waits_for_a_first_index() {
        let vault = Vault::legacy(5);
        let id = vault.scope.vault_id.clone();
        crate::vault_tree::set_first_index_state(vault.conn(), &id, "running").unwrap();
        files_read();
        reconcile_legacy_tags(vault.conn(), &id, stop_after(1)).unwrap();
        assert_eq!(files_read(), 0);
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 0);
    }

    #[test]
    fn each_chunk_seeks_to_its_place() {
        let vault = Vault::new(1);
        let plan = |sql: &str| -> String {
            vault
                .conn()
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
                .join("; ")
        };
        let notes = plan(
            "SELECT id,path,revision FROM knowledge_notes
             WHERE rowid > COALESCE((SELECT rowid FROM knowledge_notes WHERE id='a'),0)
               AND +vault_id='v' AND +deleted=0 ORDER BY rowid LIMIT 200",
        );
        assert!(notes.contains("(rowid>?)") && !notes.contains("TEMP B-TREE"), "{notes}");
        let tags = plan(
            "SELECT note_id, NOT EXISTS(SELECT 1 FROM notes n WHERE n.id=t.note_id)
             FROM tags t WHERE note_id > 'a' AND note_id < 'b' ORDER BY note_id LIMIT 2000",
        );
        assert!(tags.contains("note_id>?") && !tags.contains("TEMP B-TREE"), "{tags}");
    }

    #[test]
    fn a_locked_database_only_delays_the_pass() {
        let vault = Vault::on_disk(5);
        vault.index();
        vault.set_stamp(0);
        vault.conn().execute_batch("DELETE FROM tags").unwrap();
        let other = vault.lock_database();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        });
        reconcile_legacy_tags(vault.conn(), &vault.scope.vault_id, || true).unwrap();
        holder.join().unwrap();
        assert_eq!(vault.number("SELECT count(*) FROM tags"), 5);
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 1);
    }

    #[test]
    fn a_locked_database_does_not_hold_back_the_end_of_the_pass() {
        let vault = Vault::on_disk(5);
        vault.index();
        vault.set_stamp(0);
        let other = vault.lock_database();
        let wanted = Cell::new(20);
        let id = vault.scope.vault_id.clone();
        vault.conn().execute_batch("").unwrap();
        // Nothing differs, so only the stamp has to wait; then the vault is left.
        let started = Instant::now();
        reconcile_legacy_tags(vault.conn(), &id, || {
            wanted.set(wanted.get() - 1);
            wanted.get() > 0
        })
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        other.execute_batch("COMMIT").unwrap();
    }

    #[test]
    fn a_vault_left_during_a_lock_stops_the_pass_without_an_error() {
        let vault = Vault::on_disk(5);
        vault.index();
        vault.set_stamp(0);
        vault.conn().execute_batch("DELETE FROM tags").unwrap();
        let other = vault.lock_database();
        let left = Cell::new(6u32);
        reconcile_legacy_tags(vault.conn(), &vault.scope.vault_id, || {
            left.set(left.get().saturating_sub(1));
            left.get() > 0
        })
        .unwrap();
        other.execute_batch("COMMIT").unwrap();
        assert_eq!(vault.number("SELECT count(*) FROM tags"), 0);
        assert_eq!(vault.number("SELECT tags_reconciled_v1 FROM knowledge_vaults"), 0);
    }

    #[test]
    fn another_error_ends_the_pass_after_a_few_tries() {
        let vault = Vault::legacy(5);
        vault.conn().execute_batch("DROP TABLE aliases").unwrap();
        files_read();
        let error = reconcile_legacy_tags(vault.conn(), &vault.scope.vault_id, || true).unwrap_err();
        assert!(error.contains("aliases"), "{error}");
        // The first note of the chunk each time, and no spinning.
        assert_eq!(files_read(), 1 + ERROR_TRIES as usize);
    }
}

//! Topic counts kept in tables, so that a page of topics does not read every
//! tag of the vault.
//!
//! Whatever changes the tags, title, place or visibility of a note marks its
//! path (`mark`) in the same transaction. The counts are brought up to date
//! from those paths before they are read, or beside the reader when there are
//! many, who is then shown the counts as they last were. `topic_members` holds
//! what each note contributes, so a change is taken off and put on exactly. A
//! path is long, so `topic_ids` gives each note a number to stand for it, and
//! each topic of `topic_counts` has one too.
//!
//! There are no triggers: any trigger on a table makes a statement on it open
//! a statement journal, at which the full-text index writes its pending terms
//! out, several times the cost of the note itself. What is written without
//! this code, by an older Prism, is found by `check_on_open`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension, Params};

/// Changed notes brought up to date while the reader waits.
const INLINE_NOTES: i64 = 2_000;
/// The most one transaction counts, and the longest it goes on counting, so
/// that saves are not kept waiting.
const BATCH_NOTES: i64 = 500;
const BATCH_TIME: Duration = Duration::from_millis(100);
/// Left between two transactions for a waiting writer to get in.
const BETWEEN: Duration = Duration::from_millis(20);
/// Tags marked per transaction on the first count.
const MARK_PAGE: i64 = if cfg!(test) { 100 } else { 2_000 };
/// Notes compared before the next pause of a check.
const CHECK_PAGE: i64 = if cfg!(test) { 3 } else { 500 };
/// How long counts that look untouched are believed without being compared.
const CHECK_AGE: i64 = 24 * 60 * 60;

/// The counts of one vault, ready to be read.
#[derive(Clone, Copy)]
pub(super) struct Counts {
    pub vault: i64,
    /// Moves whenever a count, a title or a membership does.
    pub version: i64,
    /// No change is left to be counted.
    pub current: bool,
}

/// Runs a marking insert. Where there are no topic tables yet nothing is to be
/// marked: the first count reads everything.
fn marking(conn: &Connection, sql: &str, bind: impl Params) {
    if is_paused(conn) {
        return;
    }
    let done = conn
        .prepare_cached(sql)
        .and_then(|mut stmt| stmt.execute(bind));
    if let Err(error) = done {
        if !error.to_string().contains("no such table: topic_dirty") {
            log::warn!("topic counts: a change was not marked: {error}");
        }
    }
}

/// The tags, title, place or visibility of the note at `path` change. `OR
/// IGNORE` and no trigger on the table: the insert opens no statement journal.
pub(crate) fn mark(conn: &Connection, path: &str) {
    marking(
        conn,
        "INSERT OR IGNORE INTO topic_dirty(note_id) VALUES(?1)",
        [path],
    );
}

/// As `mark`, for each path the `SELECT` returns.
pub(crate) fn mark_selected(conn: &Connection, select: &str, bind: impl Params) {
    marking(
        conn,
        &format!("INSERT OR IGNORE INTO topic_dirty(note_id) {select}"),
        bind,
    );
}

/// As `mark`, for the notes under a folder that have tags or are counted.
pub(crate) fn mark_range(conn: &Connection, lower: &str, upper: &str) {
    mark_selected(
        conn,
        "SELECT note_id FROM tags WHERE note_id>=?1 AND note_id<?2",
        [lower, upper],
    );
    mark_selected(
        conn,
        "SELECT path FROM topic_ids WHERE path>=?1 AND path<?2",
        [lower, upper],
    );
}

/// Makes the tables where they are missing. What an unreleased version of this
/// made, triggers among it, goes.
fn ensure_schema(conn: &Connection) -> Result<(), String> {
    if crate::knowledge::table_exists(conn, "topic_state") {
        return Ok(());
    }
    transaction(conn, || {
        let old: Vec<(String, String)> = conn
            .prepare(
                "SELECT type,name FROM sqlite_master
                 WHERE type IN ('trigger','table') AND name GLOB 'topic_*'
                   AND name<>'topic_rename_journal' AND name<>'topic_rename_backups'
                 ORDER BY type DESC",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (kind, name) in old {
            if [
                "topic_dirty",
                "topic_hidden",
                "topic_ids",
                "topic_vaults",
                "topic_members",
                "topic_counts",
            ]
            .contains(&name.as_str())
                || kind == "trigger"
            {
                conn.execute_batch(&format!("DROP {kind} IF EXISTS {name}"))?;
            }
        }
        conn.execute_batch(SCHEMA)
    })
}

const SCHEMA: &str = "CREATE TABLE topic_state(id INTEGER PRIMARY KEY);
 CREATE TABLE topic_dirty(note_id TEXT PRIMARY KEY) WITHOUT ROWID;
 CREATE TABLE topic_ids(note INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
 CREATE TABLE topic_vaults(
     vault INTEGER PRIMARY KEY, vault_id TEXT NOT NULL UNIQUE,
     tagged INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 0,
     marked INTEGER NOT NULL DEFAULT 0, ready INTEGER NOT NULL DEFAULT 0,
     -- The fingerprint when the counts were last complete, and when the tags
     -- were last compared with them.
     seen TEXT NOT NULL DEFAULT '', checked INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE topic_counts(
     topic INTEGER PRIMARY KEY, vault INTEGER NOT NULL, key TEXT NOT NULL,
     tag TEXT NOT NULL, notes INTEGER NOT NULL,
     -- The path whose spelling is shown, '' when it has to be looked for, and
     -- whether there is more than one spelling to look among.
     first TEXT NOT NULL, mixed INTEGER NOT NULL,
     UNIQUE(vault,key));
 CREATE TABLE topic_members(
     topic INTEGER NOT NULL, title TEXT NOT NULL COLLATE NOCASE,
     note INTEGER NOT NULL,
     PRIMARY KEY(topic,title,note)) WITHOUT ROWID;
 CREATE INDEX idx_topic_members_note ON topic_members(note);";

fn transaction<T>(
    conn: &Connection,
    work: impl FnOnce() -> rusqlite::Result<T>,
) -> Result<T, String> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| e.to_string())?;
    let done = work().and_then(|value| conn.execute_batch("COMMIT").map(|_| value));
    if done.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    done.map_err(|e| e.to_string())
}

/// Marks the paths `source` holds in `range`, a page per transaction, so that
/// saves are not kept waiting. A restart begins again, which marks nothing
/// twice; changes made meanwhile mark themselves.
fn mark_pages(
    conn: &Connection,
    source: (&str, &str),
    range: &(String, String),
) -> Result<(), String> {
    let (table, path) = source;
    let mut after = range.0.clone();
    loop {
        let end: Option<String> = conn
            .query_row(
                &format!(
                    "SELECT {path} FROM {table} WHERE {path}>?1 AND {path}<?2
                     ORDER BY {path} LIMIT 1 OFFSET ?3"
                ),
                params![after, range.1, MARK_PAGE - 1],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO topic_dirty(note_id)
                 SELECT {path} FROM {table}
                 WHERE {path}>?1 AND {path}<?2 AND (?3 IS NULL OR {path}<=?3)"
            ),
            params![after, range.1, end],
        )
        .map_err(|e| e.to_string())?;
        match end {
            Some(end) => after = end,
            None => return Ok(()),
        }
        std::thread::sleep(BETWEEN);
    }
}

#[cfg(test)]
pub(super) fn mark_all(conn: &Connection, vault_id: &str, root: &Path) -> Result<(), String> {
    ensure_schema(conn)?;
    register(conn, vault_id, &super::vault_path_range(root)).map(|_| ())
}

/// The number of the vault, with all its tagged notes marked once.
fn register(conn: &Connection, vault_id: &str, range: &(String, String)) -> Result<i64, String> {
    let row = || {
        conn.query_row(
            "SELECT vault,marked FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())
    };
    if let Some((vault, true)) = row()? {
        return Ok(vault);
    }
    conn.execute(
        "INSERT OR IGNORE INTO topic_vaults(vault_id) VALUES(?1)",
        [vault_id],
    )
    .map_err(|e| e.to_string())?;
    let vault = row()?.ok_or("topic vault row missing")?.0;
    mark_pages(conn, ("tags", "note_id"), range)?;
    // Notes whose tags may have gone while nothing was watching.
    mark_pages(conn, ("topic_ids", "path"), range)?;
    // Everything is about to be read, so nothing is left to compare.
    conn.execute(
        "UPDATE topic_vaults SET marked=1,checked=unixepoch() WHERE vault=?1",
        [vault],
    )
    .map_err(|e| e.to_string())?;
    Ok(vault)
}

/// Databases whose first index is running in this process.
fn paused() -> &'static Mutex<Vec<String>> {
    static PAUSED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    PAUSED.get_or_init(Default::default)
}

fn database_of(conn: &Connection) -> String {
    // A database in memory is its connection's own.
    match conn.path() {
        Some(path) if !path.is_empty() => path.to_string(),
        _ => format!("{conn:p}"),
    }
}

/// While this lives nothing is marked or counted.
pub(crate) struct Paused(String);

impl Drop for Paused {
    fn drop(&mut self) {
        let mut paused = paused().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = paused.iter().position(|database| *database == self.0) {
            paused.swap_remove(at);
        }
    }
}

fn is_paused(conn: &Connection) -> bool {
    let paused = paused().lock().unwrap_or_else(|e| e.into_inner());
    // Nearly always empty, and `mark` asks for every note written.
    !paused.is_empty() && paused.contains(&database_of(conn))
}

/// Stops marking and counting for a write of every row of a vault. Everything
/// is marked again by the first count afterwards.
pub(super) fn pause(conn: &Connection) -> (Paused, Result<(), String>) {
    let database = database_of(conn);
    paused()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(database.clone());
    let unmarked = if crate::knowledge::table_exists(conn, "topic_state") {
        conn.execute("UPDATE topic_vaults SET marked=0", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else {
        Ok(())
    };
    (Paused(database), unmarked)
}

/// Something that moves with nearly every write of tags or notes, whoever
/// makes it, and costs three seeks.
fn fingerprint(conn: &Connection) -> String {
    conn.query_row(
        "SELECT coalesce((SELECT max(rowid) FROM tags),0)||':'||
                coalesce((SELECT max(rowid) FROM notes),0)||':'||
                coalesce((SELECT max(sequence) FROM knowledge_events),0)",
        [],
        |r| r.get(0),
    )
    .unwrap_or_default()
}

/// Vaults whose counts this run has compared or found untouched. Only their
/// fingerprint is kept: before that a change made elsewhere would be taken in.
fn compared() -> &'static Mutex<HashSet<String>> {
    static COMPARED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    COMPARED.get_or_init(Default::default)
}

fn compared_key(conn: &Connection, vault: i64) -> String {
    format!("{}|{vault}", database_of(conn))
}

/// When a vault is opened: if the database may have been written without
/// marking, or has not been compared for a day, compares the counts with the
/// tags and marks what differs. Says whether it compared.
pub(super) fn check_on_open(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<bool, String> {
    if is_paused(conn) || !crate::knowledge::table_exists(conn, "tags") {
        return Ok(false);
    }
    ensure_schema(conn)?;
    let known: Option<(i64, bool, String, bool)> = conn
        .query_row(
            "SELECT vault,marked,seen,unixepoch()-checked>=?2
             FROM topic_vaults WHERE vault_id=?1",
            params![vault_id, CHECK_AGE],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut read = false;
    // A vault still to be marked is read in full by its count.
    if let Some((vault, true, seen, old)) = known {
        if old || seen != fingerprint(conn) {
            compare(conn, vault, vault_id, &super::vault_path_range(root))?;
            conn.execute(
                "UPDATE topic_vaults SET checked=unixepoch() WHERE vault=?1",
                [vault],
            )
            .map_err(|e| e.to_string())?;
            read = true;
        }
        compared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(compared_key(conn, vault));
    }
    counts(conn, vault_id, root)?;
    Ok(read)
}

/// Marks every note of the vault whose tags or title are not what is counted.
/// It only reads, a page at a time, and writes the paths that differ.
pub(super) fn compare(
    conn: &Connection,
    vault: i64,
    vault_id: &str,
    range: &(String, String),
) -> Result<(), String> {
    for (table, path) in [("tags", "note_id"), ("topic_ids", "path")] {
        let mut after = range.0.clone();
        loop {
            let notes: Vec<String> = conn
                .prepare_cached(&format!(
                    "SELECT DISTINCT {path} FROM {table} WHERE {path}>?1 AND {path}<?2
                     ORDER BY {path} LIMIT ?3"
                ))
                .and_then(|mut stmt| {
                    stmt.query_map(params![after, range.1, CHECK_PAGE], |r| r.get(0))?
                        .collect()
                })
                .map_err(|e| e.to_string())?;
            let Some(last) = notes.last() else {
                break;
            };
            after = last.clone();
            let mut wrong = Vec::new();
            for note in &notes {
                if differs(conn, vault, vault_id, note).map_err(|e| e.to_string())? {
                    wrong.push(note);
                }
            }
            if !wrong.is_empty() {
                let wrong = serde_json::to_string(&wrong).map_err(|e| e.to_string())?;
                // Not `mark_selected`: outside a change of its own, a mark that
                // fails would be lost, and the vault taken as compared.
                conn.execute(
                    "INSERT OR IGNORE INTO topic_dirty(note_id) SELECT value FROM json_each(?1)",
                    [wrong],
                )
                .map_err(|e| e.to_string())?;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}

/// Whether counting `note` again would change anything.
fn differs(conn: &Connection, vault: i64, vault_id: &str, note: &str) -> rusqlite::Result<bool> {
    let (title, new) = held(conn, vault_id, note)?;
    let number: Option<i64> = conn
        .prepare_cached("SELECT note FROM topic_ids WHERE path=?1")?
        .query_row([note], |r| r.get(0))
        .optional()?;
    let tagged = || -> rusqlite::Result<bool> {
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE note_id=?1)")?
            .query_row([note], |r| r.get(0))
    };
    let Some(number) = number else {
        return tagged();
    };
    let mut stmt = conn.prepare_cached(
        "SELECT c.key,c.tag,c.first,c.mixed,m.title
         FROM topic_members m INDEXED BY idx_topic_members_note
         CROSS JOIN topic_counts c ON c.topic=m.topic
         WHERE m.note=?1 AND c.vault=?2",
    )?;
    let mut rows = stmt.query(params![number, vault])?;
    let mut counted = 0;
    while let Some(row) = rows.next()? {
        let (key, tag, first): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let (mixed, was): (bool, String) = (row.get(3)?, row.get(4)?);
        let Some(spelled) = new.get(&key) else {
            return Ok(true);
        };
        if was != title || (*spelled != tag && (first == note || !mixed)) {
            return Ok(true);
        }
        counted += 1;
    }
    Ok(counted != new.len() || (counted == 0 && !tagged()?))
}

/// Changed notes of the vault not yet counted, counted no further than `limit`.
fn pending(conn: &Connection, range: &(String, String), limit: i64) -> Result<i64, String> {
    conn.prepare_cached(
        "SELECT count(*) FROM (SELECT 1 FROM topic_dirty
         WHERE note_id>=?1 AND note_id<?2 LIMIT ?3)",
    )
    .and_then(|mut stmt| stmt.query_row(params![range.0, range.1, limit], |r| r.get(0)))
    .map_err(|e| e.to_string())
}

/// The title of a note that is to be counted in the vault and the topics it
/// names; no topics for one that is not.
fn held(
    conn: &Connection,
    vault_id: &str,
    note: &str,
) -> rusqlite::Result<(String, BTreeMap<String, String>)> {
    // The condition of `TOPIC_SCAN_SQL`.
    let title: Option<String> = conn
        .prepare_cached(
            "SELECT COALESCE(n.title,kn.title,'') FROM (SELECT ?1 AS id) x
             LEFT JOIN notes n ON n.id=x.id
             LEFT JOIN knowledge_notes kn ON kn.path=x.id AND kn.vault_id=?2
             WHERE (n.id IS NOT NULL OR (kn.id IS NOT NULL AND kn.deleted=0))
               AND COALESCE(kn.deleted,0)=0",
        )?
        .query_row(params![note, vault_id], |r| r.get(0))
        .optional()?;
    Ok(match title {
        Some(title) => (title, spellings(conn, note)?),
        None => Default::default(),
    })
}

/// Brings the counts of one note up to date in one vault, and says whether
/// anything moved.
fn count_note(conn: &Connection, vault: i64, vault_id: &str, note: &str) -> rusqlite::Result<bool> {
    let (title, new) = held(conn, vault_id, note)?;
    let number: Option<i64> = conn
        .prepare_cached("SELECT note FROM topic_ids WHERE path=?1")?
        .query_row([note], |r| r.get(0))
        .optional()?;
    let number = match number {
        Some(number) => number,
        // No number, so no member: one is given to a note with tags, shown or
        // not, so that a check knows it has been counted.
        None => {
            let added = conn
                .prepare_cached(
                    "INSERT INTO topic_ids(path) SELECT ?1
                     WHERE EXISTS(SELECT 1 FROM tags WHERE note_id=?1)",
                )?
                .execute([note])?;
            if added == 0 {
                return Ok(false);
            }
            conn.last_insert_rowid()
        }
    };
    let old: BTreeMap<String, (i64, String)> = conn
        .prepare_cached(
            "SELECT c.key,c.topic,m.title
             FROM topic_members m INDEXED BY idx_topic_members_note
             CROSS JOIN topic_counts c ON c.topic=m.topic
             WHERE m.note=?1 AND c.vault=?2",
        )?
        .query_map(params![number, vault], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut moved = false;
    for (key, (topic, was)) in &old {
        if new.contains_key(key) && *was == title {
            continue;
        }
        conn.prepare_cached("DELETE FROM topic_members WHERE topic=?1 AND title=?2 AND note=?3")?
            .execute(params![topic, was, number])?;
        moved = true;
    }
    let touched: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for key in touched {
        let had = old.get(key);
        let spelled = new.get(key);
        let (topic, changed) = count_topic(
            conn,
            vault,
            key,
            note,
            had.is_some(),
            spelled.map(String::as_str),
        )?;
        moved |= changed;
        if spelled.is_some() && had.map_or(true, |(_, was)| *was != title) {
            conn.prepare_cached("INSERT INTO topic_members(topic,title,note) VALUES(?1,?2,?3)")?
                .execute(params![topic, title, number])?;
            moved = true;
        }
        if spelled.is_none() {
            settle_spelling(conn, topic)?;
        }
    }
    let delta = i64::from(!new.is_empty()) - i64::from(!old.is_empty());
    if delta != 0 {
        conn.prepare_cached("UPDATE topic_vaults SET tagged=tagged+?2 WHERE vault=?1")?
            .execute(params![vault, delta])?;
    }
    conn.prepare_cached(
        "DELETE FROM topic_ids WHERE note=?1
         AND NOT EXISTS(SELECT 1 FROM tags WHERE note_id=?2)
         AND NOT EXISTS(SELECT 1 FROM topic_members INDEXED BY idx_topic_members_note
                        WHERE note=?1)",
    )?
    .execute(params![number, note])?;
    Ok(moved)
}

/// The topics the tags of a note name, each as the note first spells it.
fn spellings(conn: &Connection, path: &str) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut stmt =
        conn.prepare_cached("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name")?;
    let mut rows = stmt.query([path])?;
    let mut spellings = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        if let Some(key) = crate::db::tag_key(&raw) {
            spellings
                .entry(key)
                .or_insert_with(|| crate::db::normalize_tag(&raw).unwrap_or(raw));
        }
    }
    Ok(spellings)
}

/// Takes what the note at `path` gave to the count of a topic off it and puts
/// on what it gives now. Returns the number of the topic and whether what is
/// shown of it changed. The spelling shown is that of the first path of the
/// topic, as a reading of the tags finds it.
fn count_topic(
    conn: &Connection,
    vault: i64,
    key: &str,
    path: &str,
    had: bool,
    spelled: Option<&str>,
) -> rusqlite::Result<(i64, bool)> {
    let known: Option<(i64, String, i64, String, bool)> = conn
        .prepare_cached(
            "SELECT topic,tag,notes,first,mixed FROM topic_counts WHERE vault=?1 AND key=?2",
        )?
        .query_row(params![vault, key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let Some((topic, mut tag, mut notes, mut first, mut mixed)) = known else {
        // A topic nobody had: the note is all of it.
        let Some(spelled) = spelled else {
            return Ok((0, false));
        };
        conn.prepare_cached(
            "INSERT INTO topic_counts(vault,key,tag,notes,first,mixed) VALUES(?1,?2,?3,1,?4,0)",
        )?
        .execute(params![vault, key, spelled, path])?;
        return Ok((conn.last_insert_rowid(), true));
    };
    let shown = tag.clone();
    let delta = i64::from(spelled.is_some()) - i64::from(had);
    notes += delta;
    if notes <= 0 {
        conn.prepare_cached("DELETE FROM topic_counts WHERE topic=?1")?
            .execute([topic])?;
        return Ok((topic, true));
    }
    match spelled {
        Some(spelled) => {
            mixed |= spelled != tag;
            if !first.is_empty() && path <= first.as_str() {
                first = path.to_string();
                tag = spelled.to_string();
            }
        }
        None if path == first => first.clear(),
        None => {}
    }
    conn.prepare_cached("UPDATE topic_counts SET tag=?2,notes=?3,first=?4,mixed=?5 WHERE topic=?1")?
        .execute(params![topic, tag, notes, first, mixed])?;
    Ok((topic, delta != 0 || tag != shown))
}

/// Only a topic with several spellings has to be read through for the one to
/// show, and only when its first note has left.
fn settle_spelling(conn: &Connection, topic: i64) -> rusqlite::Result<()> {
    let lost: Option<String> = conn
        .prepare_cached("SELECT key FROM topic_counts WHERE topic=?1 AND mixed AND first=''")?
        .query_row([topic], |r| r.get(0))
        .optional()?;
    let Some(key) = lost else {
        return Ok(());
    };
    let first: Option<String> = conn
        .prepare_cached(
            "SELECT i.path FROM topic_members m CROSS JOIN topic_ids i ON i.note=m.note
             WHERE m.topic=?1 ORDER BY i.path LIMIT 1",
        )?
        .query_row([topic], |r| r.get(0))
        .optional()?;
    let Some(first) = first else {
        return Ok(());
    };
    // A first note that no longer names the topic is waiting to be counted.
    if let Some(tag) = spellings(conn, &first)?.remove(&key) {
        conn.prepare_cached("UPDATE topic_counts SET tag=?2,first=?3 WHERE topic=?1")?
            .execute(params![topic, tag, first])?;
    }
    Ok(())
}

/// Counts one batch of the changed notes in `range`, in every vault that holds
/// them, and says whether there may be more.
fn count_batch(conn: &Connection, range: &(String, String)) -> Result<bool, String> {
    transaction(conn, || {
        let vaults: Vec<(i64, String, (String, String))> = conn
            .prepare_cached(
                "SELECT t.vault,t.vault_id,v.root FROM topic_vaults t
                 JOIN knowledge_vaults v ON v.id=t.vault_id",
            )?
            .query_map([], |r| {
                let root: String = r.get(2)?;
                Ok((r.get(0)?, r.get(1)?, super::vault_path_range(Path::new(&root))))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let notes: Vec<String> = conn
            .prepare_cached(
                "SELECT note_id FROM topic_dirty WHERE note_id>=?1 AND note_id<?2 LIMIT ?3",
            )?
            .query_map(params![range.0, range.1, BATCH_NOTES], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut moved = BTreeSet::new();
        let started = Instant::now();
        let mut counted = 0;
        for note in &notes {
            for (vault, vault_id, within) in &vaults {
                if note >= &within.0
                    && note < &within.1
                    && count_note(conn, *vault, vault_id, note)?
                {
                    moved.insert(*vault);
                }
            }
            conn.prepare_cached("DELETE FROM topic_dirty WHERE note_id=?1")?
                .execute([note])?;
            counted += 1;
            if started.elapsed() >= BATCH_TIME {
                break;
            }
        }
        for vault in moved {
            conn.prepare_cached("UPDATE topic_vaults SET version=version+1 WHERE vault=?1")?
                .execute([vault])?;
        }
        Ok(counted < notes.len() || notes.len() as i64 == BATCH_NOTES)
    })
}

/// Counts every changed note of the vault. Its counts are complete from then on.
fn drain(conn: &Connection, vault: i64, range: &(String, String)) -> Result<(), String> {
    if pending(conn, range, 1)? > 0 {
        while count_batch(conn, range)? {
            std::thread::sleep(BETWEEN);
        }
    }
    let kept = compared()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&compared_key(conn, vault));
    if kept {
        let now = fingerprint(conn);
        conn.execute(
            "UPDATE topic_vaults SET seen=?2 WHERE vault=?1 AND seen<>?2",
            params![vault, now],
        )
        .map_err(|e| e.to_string())?;
    }
    let ready: bool = conn
        .query_row(
            "SELECT ready FROM topic_vaults WHERE vault=?1",
            [vault],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !ready {
        conn.execute("UPDATE topic_vaults SET ready=1 WHERE vault=?1", [vault])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn counting() -> &'static Mutex<HashSet<String>> {
    static COUNTING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    COUNTING.get_or_init(Default::default)
}

fn counting_key(path: &Path, vault_id: &str) -> String {
    format!("{}|{vault_id}", path.display())
}

fn is_counting(key: &str) -> bool {
    counting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(key)
}

/// Whether a count of this vault runs beside its readers.
#[cfg(test)]
pub(super) fn counting_beside(conn: &Connection, vault_id: &str) -> bool {
    let path = PathBuf::from(conn.path().unwrap_or_default());
    is_counting(&counting_key(&path, vault_id))
}

/// Whether counting the vault would keep its reader waiting.
fn much_to_count(
    conn: &Connection,
    vault_id: &str,
    range: &(String, String),
) -> Result<bool, String> {
    let marked = conn
        .query_row(
            "SELECT marked FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| r.get::<_, bool>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if marked == Some(true) {
        return Ok(pending(conn, range, INLINE_NOTES + 1)? > INLINE_NOTES);
    }
    // Everything tagged is still to be marked.
    conn.query_row(
        "SELECT count(*) FROM (SELECT 1 FROM tags WHERE note_id>=?1 AND note_id<?2 LIMIT ?3)",
        params![range.0, range.1, INLINE_NOTES + 1],
        |r| r.get::<_, i64>(0),
    )
    .map(|tags| tags > INLINE_NOTES)
    .map_err(|e| e.to_string())
}

/// Counts on a connection of its own, one count per vault at a time.
fn count_beside(path: PathBuf, vault_id: &str, range: (String, String)) {
    let vault_id = vault_id.to_string();
    let key = counting_key(&path, &vault_id);
    if !counting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    std::thread::spawn(move || {
        // What is left to count is stored, so another try goes on from there.
        let counted = crate::db::retry_busy(&|| true, || {
            let conn =
                Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .and_then(|conn| {
                        conn.busy_timeout(Duration::from_secs(120))?;
                        // Counting touches pages all over the database.
                        conn.execute_batch(
                            "PRAGMA synchronous=NORMAL; PRAGMA cache_size=-65536",
                        )?;
                        Ok(conn)
                    })
                    .map_err(|e| e.to_string())?;
            let vault = register(&conn, &vault_id, &range)?;
            drain(&conn, vault, &range)
        });
        if let Err(error) = counted {
            log::warn!("topic counts: {error}");
        }
        counting()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    });
}

/// As `counts`, without starting to store counts that nothing has asked for.
pub(super) fn counts_if_built(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<Option<Counts>, String> {
    if !crate::knowledge::table_exists(conn, "topic_state") {
        return Ok(None);
    }
    counts(conn, vault_id, root)
}

/// The stored counts of the vault, brought up to date first when that is
/// quick. `None` while there are none yet to show: the caller reads the tags.
pub(super) fn counts(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<Option<Counts>, String> {
    for table in ["tags", "notes", "knowledge_notes", "knowledge_vaults"] {
        if !crate::knowledge::table_exists(conn, table) {
            return Ok(None);
        }
    }
    let range = super::vault_path_range(root);
    let file = conn
        .path()
        .filter(|path| !path.is_empty() && *path != ":memory:")
        .map(PathBuf::from);
    // A reader does not wait out a writer: it shows what was counted before.
    if file.is_some() {
        conn.busy_timeout(Duration::from_millis(200))
            .map_err(|e| e.to_string())?;
    }
    // During a first index nothing is counted: the counts as they were are
    // shown, as being counted.
    let held_off = is_paused(conn);
    let mut beside = held_off;
    let brought_up_to_date = (|| -> Result<(), String> {
        if held_off {
            return Ok(());
        }
        ensure_schema(conn)?;
        match &file {
            Some(path)
                if is_counting(&counting_key(path, vault_id))
                    || much_to_count(conn, vault_id, &range)? =>
            {
                beside = true;
                count_beside(path.clone(), vault_id, range.clone());
                Ok(())
            }
            _ => drain(conn, register(conn, vault_id, &range)?, &range),
        }
    })();
    if file.is_some() {
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
    }
    if let Err(error) = brought_up_to_date {
        log::debug!("topic counts not brought up to date: {error}");
    }
    // Where the tables could not even be made there is nothing to read.
    if !crate::knowledge::table_exists(conn, "topic_state") {
        return Ok(held_off.then_some(Counts {
            vault: -1,
            version: 0,
            current: false,
        }));
    }
    let row: Option<(i64, i64, bool, bool)> = conn
        .query_row(
            "SELECT vault,version,marked,ready FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    // While a count runs beside, what it has so far is shown, however little.
    let (vault, version, marked, ready) = match row {
        Some(row) if row.3 || beside => row,
        None if beside => (-1, 0, false, false),
        _ => return Ok(None),
    };
    Ok(Some(Counts {
        vault,
        version,
        current: !held_off && ready && marked && pending(conn, &range, 1)? == 0,
    }))
}

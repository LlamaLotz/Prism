//! Topic counts kept in tables, so that a page of topics does not read every
//! tag of the vault.
//!
//! Triggers note the path of every note whose tags, title or place change, in
//! the transaction that changes it: whoever writes, this program or an older
//! one, the path is there. The counts are brought up to date from those paths
//! before they are read, or beside the reader when there are many, who is then
//! shown the counts as they last were. `topic_members` holds what each note
//! contributes, so a change is taken off and put on exactly.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

/// Changed notes brought up to date while the reader waits.
const INLINE_NOTES: i64 = 2_000;
/// Notes per transaction, so that saves are not kept waiting.
const BATCH_NOTES: i64 = 500;
const TRIGGERS: i64 = 9;

/// The counts of one vault, ready to be read.
#[derive(Clone, Copy)]
pub(super) struct Counts {
    pub vault: i64,
    /// Moves whenever a count, a title or a membership does.
    pub version: i64,
    /// No change is left to be counted.
    pub current: bool,
}

/// Marks a path a statement changes. `NOT EXISTS`, since a conflict clause of
/// the writing statement would replace one written here.
fn mark(path: &str, when: &str) -> String {
    format!(
        "INSERT INTO topic_dirty(note_id) SELECT {path} WHERE ({when})
         AND NOT EXISTS(SELECT 1 FROM topic_dirty WHERE note_id={path});"
    )
}

fn schema_sql() -> String {
    // Triggers name no table of the app but their own: SQLite checks every
    // trigger when a table is renamed, so one that named `tags` would stop any
    // rebuild of it.
    let tagged = |path: &str| {
        format!(
            "EXISTS(SELECT 1 FROM topic_members WHERE note_id={path})
             OR EXISTS(SELECT 1 FROM topic_hidden WHERE note_id={path})"
        )
    };
    let mut sql = String::from(
        "CREATE TABLE IF NOT EXISTS topic_dirty(note_id TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS topic_hidden(note_id TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS topic_vaults(
             vault INTEGER PRIMARY KEY, vault_id TEXT NOT NULL UNIQUE,
             tagged INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 0,
             marked INTEGER NOT NULL DEFAULT 0, ready INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS topic_members(
             vault INTEGER NOT NULL, key TEXT NOT NULL, note_id TEXT NOT NULL,
             tag TEXT NOT NULL, title TEXT NOT NULL COLLATE NOCASE,
             PRIMARY KEY(vault,key,note_id)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_topic_members_note ON topic_members(note_id,vault);
         CREATE INDEX IF NOT EXISTS idx_topic_members_page
             ON topic_members(vault,key,title,note_id);
         CREATE TABLE IF NOT EXISTS topic_counts(
             vault INTEGER NOT NULL, key TEXT NOT NULL, tag TEXT NOT NULL,
             notes INTEGER NOT NULL, PRIMARY KEY(vault,key)) WITHOUT ROWID;",
    );
    let mut trigger = |name: &str, event: &str, body: String| {
        sql.push_str(&format!(
            "CREATE TRIGGER IF NOT EXISTS topic_{name} AFTER {event} BEGIN {body} END;"
        ));
    };
    trigger("tag_added", "INSERT ON tags", mark("NEW.note_id", "1"));
    trigger("tag_removed", "DELETE ON tags", mark("OLD.note_id", "1"));
    trigger(
        "tag_changed",
        "UPDATE ON tags",
        mark("OLD.note_id", "1") + &mark("NEW.note_id", "1"),
    );
    for (table, key, columns, changed) in [
        (
            "knowledge_notes",
            "path",
            "path,title,deleted,vault_id",
            "OLD.path IS NOT NEW.path OR OLD.title IS NOT NEW.title
             OR OLD.deleted IS NOT NEW.deleted OR OLD.vault_id IS NOT NEW.vault_id",
        ),
        (
            "notes",
            "id",
            "id,title",
            "OLD.id IS NOT NEW.id OR OLD.title IS NOT NEW.title",
        ),
    ] {
        let (old, new) = (format!("OLD.{key}"), format!("NEW.{key}"));
        trigger(
            &format!("{table}_added"),
            &format!("INSERT ON {table}"),
            mark(&new, &tagged(&new)),
        );
        trigger(
            &format!("{table}_removed"),
            &format!("DELETE ON {table}"),
            mark(&old, &tagged(&old)),
        );
        trigger(
            &format!("{table}_changed"),
            &format!("UPDATE OF {columns} ON {table}"),
            mark(&old, &format!("({changed}) AND ({})", tagged(&old)))
                + &mark(&new, &format!("({changed}) AND ({})", tagged(&new))),
        );
    }
    sql
}

/// Makes the tables and triggers where they are missing. Triggers that were
/// gone, with a table they were on, have missed changes: everything is marked
/// again.
fn ensure_schema(conn: &Connection) -> Result<(), String> {
    let triggers: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name GLOB 'topic_*'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if triggers == TRIGGERS {
        return Ok(());
    }
    transaction(conn, || {
        conn.execute_batch(&schema_sql())?;
        conn.execute("UPDATE topic_vaults SET marked=0", [])?;
        Ok(())
    })
}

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

/// The number of the vault, with all its tagged notes marked once.
fn register(conn: &Connection, vault_id: &str, range: &(String, String)) -> Result<i64, String> {
    let known: Option<(i64, bool)> = conn
        .query_row(
            "SELECT vault,marked FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((vault, true)) = known {
        return Ok(vault);
    }
    transaction(conn, || {
        conn.execute(
            "INSERT OR IGNORE INTO topic_vaults(vault_id) VALUES(?1)",
            [vault_id],
        )?;
        let vault: i64 = conn.query_row(
            "SELECT vault FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO topic_dirty(note_id)
             SELECT note_id FROM tags WHERE note_id>=?1 AND note_id<?2",
            params![range.0, range.1],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO topic_dirty(note_id)
             SELECT note_id FROM topic_members
             WHERE note_id>=?1 AND note_id<?2 AND vault=?3",
            params![range.0, range.1, vault],
        )?;
        conn.execute("UPDATE topic_vaults SET marked=1 WHERE vault=?1", [vault])?;
        Ok(vault)
    })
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

/// What a note contributes to one topic.
#[derive(PartialEq)]
struct Member {
    tag: String,
    title: String,
}

/// Brings the counts of one note up to date in one vault, and says whether
/// anything moved.
fn count_note(conn: &Connection, vault: i64, vault_id: &str, note: &str) -> rusqlite::Result<bool> {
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
    let mut new: BTreeMap<String, Member> = BTreeMap::new();
    if let Some(title) = title {
        let mut stmt =
            conn.prepare_cached("SELECT tag_name FROM tags WHERE note_id=?1 ORDER BY tag_name")?;
        let mut rows = stmt.query([note])?;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            if let Some(key) = crate::db::tag_key(&raw) {
                new.entry(key).or_insert_with(|| Member {
                    tag: crate::db::normalize_tag(&raw).unwrap_or(raw),
                    title: title.clone(),
                });
            }
        }
    }
    let old: BTreeMap<String, Member> = conn
        .prepare_cached("SELECT key,tag,title FROM topic_members INDEXED BY idx_topic_members_note
         WHERE note_id=?1 AND vault=?2")?
        .query_map(params![note, vault], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Member {
                    tag: r.get(1)?,
                    title: r.get(2)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if old == new {
        return Ok(false);
    }
    conn.prepare_cached("DELETE FROM topic_members INDEXED BY idx_topic_members_note
         WHERE note_id=?1 AND vault=?2")?
        .execute(params![note, vault])?;
    for (key, member) in &new {
        conn.prepare_cached(
            "INSERT INTO topic_members(vault,key,note_id,tag,title) VALUES(?1,?2,?3,?4,?5)",
        )?
        .execute(params![vault, key, note, member.tag, member.title])?;
    }
    let touched: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for key in touched {
        let delta = i64::from(new.contains_key(key)) - i64::from(old.contains_key(key));
        // The spelling shown is that of the first note of the topic.
        let first: Option<String> = conn
            .prepare_cached(
                "SELECT tag FROM topic_members WHERE vault=?1 AND key=?2
                 ORDER BY note_id LIMIT 1",
            )?
            .query_row(params![vault, key], |r| r.get(0))
            .optional()?;
        match first {
            Some(tag) => {
                conn.prepare_cached(
                    "INSERT INTO topic_counts(vault,key,tag,notes) VALUES(?1,?2,?3,?4)
                     ON CONFLICT(vault,key) DO UPDATE SET
                        tag=excluded.tag, notes=notes+excluded.notes",
                )?
                .execute(params![vault, key, tag, delta])?;
            }
            None => {
                conn.prepare_cached("DELETE FROM topic_counts WHERE vault=?1 AND key=?2")?
                    .execute(params![vault, key])?;
            }
        }
    }
    let delta = i64::from(!new.is_empty()) - i64::from(!old.is_empty());
    conn.prepare_cached("UPDATE topic_vaults SET tagged=tagged+?2 WHERE vault=?1")?
        .execute(params![vault, delta])?;
    Ok(true)
}

/// Counts one batch of the changed notes in `range`, in every vault that holds
/// them, and returns how many there were.
fn count_batch(conn: &Connection, range: &(String, String)) -> Result<usize, String> {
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
        for note in &notes {
            for (vault, vault_id, within) in &vaults {
                if note >= &within.0
                    && note < &within.1
                    && count_note(conn, *vault, vault_id, note)?
                {
                    moved.insert(*vault);
                }
            }
            // A counted note with tags is a member, or is kept here, so that
            // the note triggers know it: hidden, or not yet written.
            conn.prepare_cached("DELETE FROM topic_hidden WHERE note_id=?1")?
                .execute([note])?;
            conn.prepare_cached(
                "INSERT INTO topic_hidden(note_id) SELECT ?1
                 WHERE EXISTS(SELECT 1 FROM tags WHERE note_id=?1)
                   AND NOT EXISTS(SELECT 1 FROM topic_members WHERE note_id=?1)",
            )?
            .execute([note])?;
            conn.prepare_cached("DELETE FROM topic_dirty WHERE note_id=?1")?
                .execute([note])?;
        }
        for vault in moved {
            conn.prepare_cached("UPDATE topic_vaults SET version=version+1 WHERE vault=?1")?
                .execute([vault])?;
        }
        Ok(notes.len())
    })
}

/// Counts every changed note of the vault. Its counts are complete from then on.
fn drain(conn: &Connection, vault: i64, range: &(String, String)) -> Result<(), String> {
    if pending(conn, range, 1)? > 0 {
        while count_batch(conn, range)? as i64 == BATCH_NOTES {
            // Room for a save between two batches.
            std::thread::sleep(Duration::from_millis(1));
        }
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

/// Whether a count of this vault runs beside its readers.
#[cfg(test)]
pub(super) fn counting_beside(conn: &Connection, vault_id: &str) -> bool {
    let key = format!("{}|{vault_id}", conn.path().unwrap_or_default());
    counting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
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
    let key = format!("{}|{vault_id}", path.display());
    if !counting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    std::thread::spawn(move || {
        let counted = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .and_then(|conn| {
                conn.busy_timeout(Duration::from_secs(120))?;
                conn.execute_batch("PRAGMA synchronous=NORMAL")?;
                Ok(conn)
            })
            .map_err(|e| e.to_string())
            .and_then(|conn| {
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
    if !crate::knowledge::table_exists(conn, "topic_vaults") {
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
    let brought_up_to_date = (|| -> Result<(), String> {
        ensure_schema(conn)?;
        match &file {
            Some(path) if much_to_count(conn, vault_id, &range)? => {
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
    if !crate::knowledge::table_exists(conn, "topic_vaults") {
        return Ok(None);
    }
    let row: Option<(i64, i64, bool, bool)> = conn
        .query_row(
            "SELECT vault,version,marked,ready FROM topic_vaults WHERE vault_id=?1",
            [vault_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((vault, version, marked, true)) = row else {
        return Ok(None);
    };
    Ok(Some(Counts {
        vault,
        version,
        current: marked && pending(conn, &range, 1)? == 0,
    }))
}

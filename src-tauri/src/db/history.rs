//! Version history of notes: the oldest original in `note_history_base`, one
//! line patch per later version in `note_history_deltas`.
//!
//! Invariant: a patch lists every line of the version it stands for (the ` `
//! and `+` lines), next to the lines that went away (`-`). A version is
//! therefore rebuilt from its own patch alone, and removing other versions never
//! damages it. Releases that apply the patches one after another read the same
//! text, so the format and the tables must stay.
//!
//! Lines are `split('\n')`, which keeps a final newline (a last empty line) and
//! the `\r` of CRLF. Patches written before that have no final newline.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Notes above this size get no versions: every version stores the whole note.
pub const MAX_HISTORY_NOTE_BYTES: usize = 512 * 1024;
/// Patches kept per note, in bytes, besides the oldest original.
const MAX_NOTE_HISTORY_BYTES: u64 = 20 * 1024 * 1024;
/// Versions of the last 24 hours that are all kept.
const MAX_RECENT_VERSIONS: usize = 200;
/// Changed lines the diff follows before it gives up and replaces the whole
/// changed part. Bounds it to about 18 MB and a few milliseconds.
const MAX_DIFF_STEPS: usize = 3000;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

#[derive(Serialize, Debug, Clone)]
pub struct VersionInfo {
    /// `None` is the oldest original.
    pub version_id: Option<i64>,
    pub created_at: String,
    pub added: usize,
    pub removed: usize,
    /// Size of the note in this version, in bytes.
    pub size: usize,
}

#[derive(Serialize, Debug, Clone)]
pub struct VersionText {
    pub content: String,
    /// Patch from the text it was compared with to this version.
    pub changes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op<'a> {
    Equal(&'a str),
    Insert(&'a str),
    Delete(&'a str),
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

fn diff<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Op<'a>> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a_mid, b_mid) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let mut ops: Vec<Op<'a>> = Vec::with_capacity(a.len() + b.len() - prefix - suffix);
    ops.extend(a[..prefix].iter().map(|l| Op::Equal(l)));
    let (mut old, mut new) = (a_mid.iter(), b_mid.iter());
    for step in changed_steps(a_mid, b_mid).unwrap_or_default() {
        ops.extend(match step {
            Step::Keep => {
                new.next();
                old.next().map(|l| Op::Equal(l))
            }
            Step::Delete => old.next().map(|l| Op::Delete(l)),
            Step::Insert => new.next().map(|l| Op::Insert(l)),
        });
    }
    // Whatever no step covered is replaced as a whole.
    ops.extend(old.map(|l| Op::Delete(l)));
    ops.extend(new.map(|l| Op::Insert(l)));
    ops.extend(a[a.len() - suffix..].iter().map(|l| Op::Equal(l)));
    ops
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Keep,
    Delete,
    Insert,
}

/// The steps from `a` to `b`, or `None` when more than `MAX_DIFF_STEPS` lines
/// changed.
fn changed_steps(a: &[&str], b: &[&str]) -> Option<Vec<Step>> {
    if a.is_empty() || b.is_empty() || a.len().abs_diff(b.len()) > MAX_DIFF_STEPS {
        return None;
    }
    // Lines as numbers compare at once. Counting them shows a rewrite without
    // running the diff, since each line one side has more of is a change.
    let mut ids: HashMap<&str, u32> = HashMap::with_capacity(a.len().min(1 << 16));
    let mut surplus: Vec<i32> = Vec::new();
    let a: Vec<u32> = a
        .iter()
        .map(|line| {
            let id = *ids.entry(line).or_insert_with(|| {
                surplus.push(0);
                surplus.len() as u32 - 1
            });
            surplus[id as usize] += 1;
            id
        })
        .collect();
    let mut unknown = 0;
    let mut numbers = Vec::with_capacity(b.len());
    for line in b {
        match ids.get(line) {
            Some(&id) => {
                surplus[id as usize] -= 1;
                numbers.push(id);
            }
            None => {
                unknown += 1;
                if unknown > MAX_DIFF_STEPS {
                    return None;
                }
                numbers.push(u32::MAX);
            }
        }
    }
    let b = numbers;
    if unknown + surplus.iter().map(|n| n.unsigned_abs() as usize).sum::<usize>() > MAX_DIFF_STEPS {
        return None;
    }
    myers(&a, &b)
}

/// Myers' diff. Each round keeps only the diagonals it reached.
fn myers(a: &[u32], b: &[u32]) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m).min(MAX_DIFF_STEPS as isize);
    let offset = max + 1;
    let mut v = vec![0u32; 2 * max as usize + 3];
    // rows[d][(k + d) / 2] is the furthest x on diagonal k after d changes.
    let mut rows: Vec<Vec<u32>> = Vec::new();
    let found = 'search: {
        for d in 0..=max {
            let mut k = -d;
            while k <= d {
                let at = (offset + k) as usize;
                let mut x = if k == -d || (k != d && v[at - 1] < v[at + 1]) {
                    v[at + 1] as isize
                } else {
                    v[at - 1] as isize + 1
                };
                let mut y = x - k;
                while x < n && y < m && a[x as usize] == b[y as usize] {
                    x += 1;
                    y += 1;
                }
                v[at] = x as u32;
                if x >= n && y >= m {
                    break 'search Some(d);
                }
                k += 2;
            }
            rows.push((-d..=d).step_by(2).map(|k| v[(offset + k) as usize]).collect());
        }
        None
    }?;

    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=found).rev() {
        let row = &rows[d as usize - 1];
        let reached = |k: isize| row[((k + d - 1) / 2) as usize] as isize;
        let k = x - y;
        let down = k == -d || (k != d && reached(k - 1) < reached(k + 1));
        let prev_k = if down { k + 1 } else { k - 1 };
        let prev_x = reached(prev_k);
        let edit_x = if down { prev_x } else { prev_x + 1 };
        while x > edit_x {
            x -= 1;
            y -= 1;
            steps.push(Step::Keep);
        }
        if down {
            y -= 1;
            steps.push(Step::Insert);
        } else {
            x -= 1;
            steps.push(Step::Delete);
        }
    }
    steps.extend(std::iter::repeat(Step::Keep).take(x as usize));
    steps.reverse();
    Some(steps)
}

/// The patch from `old_text` to `new_text`; empty when they are the same.
pub fn generate_patch(old_text: &str, new_text: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let (a, b) = (split_lines(old_text), split_lines(new_text));
    let mut patch = String::with_capacity(old_text.len() + new_text.len() + a.len() + b.len());
    for (index, op) in diff(&a, &b).into_iter().enumerate() {
        let (mark, line) = match op {
            Op::Equal(line) => (' ', line),
            Op::Insert(line) => ('+', line),
            Op::Delete(line) => ('-', line),
        };
        if index > 0 {
            patch.push('\n');
        }
        patch.push(mark);
        patch.push_str(line);
    }
    patch
}

/// The lines of the version a patch stands for.
fn patch_lines(patch: &str) -> impl Iterator<Item = &str> {
    patch
        .split('\n')
        .filter(|line| line.starts_with(' ') || line.starts_with('+'))
        .map(|line| &line[1..])
}

fn patch_text(patch: &str) -> String {
    let mut text = String::with_capacity(patch.len());
    for (index, line) in patch_lines(patch).enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(line);
    }
    text
}

/// Runs `work` in a transaction of its own, or in a savepoint when the caller
/// already has one open.
fn atomically<T>(
    conn: &Connection,
    work: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let (begin, commit, rollback) = if conn.is_autocommit() {
        ("BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")
    } else {
        (
            "SAVEPOINT note_history",
            "RELEASE note_history",
            "ROLLBACK TO note_history; RELEASE note_history",
        )
    };
    conn.execute_batch(begin).map_err(|e| e.to_string())?;
    let result = work().and_then(|value| {
        conn.execute_batch(commit).map_err(|e| e.to_string())?;
        Ok(value)
    });
    if result.is_err() {
        let _ = conn.execute_batch(rollback);
    }
    result
}

fn base_text(conn: &Connection, note_path: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT original_content FROM note_history_base WHERE note_path = ?1",
        params![note_path],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn delta_patch(conn: &Connection, note_path: &str, id: i64) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT delta_patch FROM note_history_deltas WHERE note_path = ?1 AND id = ?2",
        params![note_path, id],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn now_seconds(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |row| row.get(0))
        .map_err(|e| e.to_string())
}

/// Saves `content` as a new version of the note unless it is the newest one
/// already. The first text seen becomes the oldest original. Returns the id of
/// a new delta.
pub fn record_note_version(
    conn: &Connection,
    note_path: &str,
    content: &str,
) -> Result<Option<i64>, String> {
    if content.len() > MAX_HISTORY_NOTE_BYTES {
        return Ok(None);
    }
    atomically(conn, || {
        let Some(base) = base_text(conn, note_path)? else {
            conn.execute(
                "INSERT INTO note_history_base (note_path, original_content) VALUES (?1, ?2)",
                params![note_path, content],
            )
            .map_err(|e| e.to_string())?;
            return Ok(None);
        };
        let newest: Option<String> = conn
            .query_row(
                "SELECT delta_patch FROM note_history_deltas WHERE note_path = ?1 ORDER BY id DESC LIMIT 1",
                params![note_path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let latest = newest.map_or(base, |patch| patch_text(&patch));
        if latest == content {
            return Ok(None);
        }
        conn.execute(
            "INSERT INTO note_history_deltas (note_path, delta_patch) VALUES (?1, ?2)",
            params![note_path, generate_patch(&latest, content)],
        )
        .map_err(|e| e.to_string())?;
        let id = conn.last_insert_rowid();
        thin_history(conn, note_path, now_seconds(conn)?, MAX_NOTE_HISTORY_BYTES)?;
        Ok(Some(id))
    })
}

struct Row {
    id: i64,
    time: i64,
    bytes: u64,
}

/// Keeps all versions of the last 24 hours (at most `MAX_RECENT_VERSIONS`),
/// then the newest of each hour for a week, of each day for a year and of each
/// week after that, and no more than `max_bytes` of patches. The original and
/// the newest version always stay.
fn thin_history(
    conn: &Connection,
    note_path: &str,
    now: i64,
    max_bytes: u64,
) -> Result<(), String> {
    let mut statement = conn
        .prepare_cached(
            "SELECT id, COALESCE(CAST(strftime('%s', created_at) AS INTEGER), ?2), octet_length(delta_patch)
             FROM note_history_deltas WHERE note_path = ?1 ORDER BY id",
        )
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map(params![note_path, now], |row| {
            Ok(Row { id: row.get(0)?, time: row.get(1)?, bytes: row.get::<_, i64>(2)? as u64 })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    let mut keep = vec![false; rows.len()];
    let mut periods = HashSet::new();
    let mut recent = 0;
    for (index, row) in rows.iter().enumerate().rev() {
        let age = now - row.time;
        keep[index] = if age <= DAY && recent < MAX_RECENT_VERSIONS {
            recent += 1;
            true
        } else {
            let period = if age <= 7 * DAY {
                (1, row.time.div_euclid(HOUR))
            } else if age <= 365 * DAY {
                (2, row.time.div_euclid(DAY))
            } else {
                (3, row.time.div_euclid(7 * DAY))
            };
            periods.insert(period) || index + 1 == rows.len()
        };
    }

    let mut kept: Vec<usize> = (0..rows.len()).filter(|&i| keep[i]).collect();
    let mut total: u64 = kept.iter().map(|&i| rows[i].bytes).sum();
    if total > max_bytes {
        let original: i64 = conn
            .query_row(
                "SELECT COALESCE(CAST(strftime('%s', created_at) AS INTEGER), ?2)
                 FROM note_history_base WHERE note_path = ?1",
                params![note_path, now],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        while total > max_bytes && kept.len() > 1 {
            // The version whose removal leaves the smallest gap for its age.
            let score = |at: usize| {
                let before = if at == 0 { original } else { rows[kept[at - 1]].time };
                let gap = rows[kept[at + 1]].time - before;
                (gap.max(0) + 1) as f64 / ((now - rows[kept[at]].time).max(0) + 1) as f64
            };
            let at = (0..kept.len() - 1)
                .min_by(|&x, &y| score(x).total_cmp(&score(y)))
                .unwrap_or(0);
            total -= rows[kept[at]].bytes;
            keep[kept.remove(at)] = false;
        }
    }
    if kept.len() == rows.len() {
        return Ok(());
    }

    for (index, row) in rows.iter().enumerate() {
        if !keep[index] {
            conn.execute("DELETE FROM note_history_deltas WHERE id = ?1", params![row.id])
                .map_err(|e| e.to_string())?;
        }
    }
    // A version whose predecessor went is compared with the one before that, so
    // that its line counts stay true.
    for (position, &index) in kept.iter().enumerate() {
        if index == 0 || keep[index - 1] {
            continue;
        }
        let previous = position.checked_sub(1).map(|p| rows[kept[p]].id);
        rebase(conn, note_path, rows[index].id, previous)?;
    }
    Ok(())
}

/// Rewrites the patch of version `id` to start from version `previous`, or from
/// the original. A version that no longer differs is removed.
fn rebase(
    conn: &Connection,
    note_path: &str,
    id: i64,
    previous: Option<i64>,
) -> Result<(), String> {
    let before = match previous {
        Some(previous) => delta_patch(conn, note_path, previous)?.map(|p| patch_text(&p)),
        None => base_text(conn, note_path)?,
    };
    let (Some(before), Some(patch)) = (before, delta_patch(conn, note_path, id)?) else {
        return Ok(());
    };
    let rewritten = generate_patch(&before, &patch_text(&patch));
    let result = if rewritten.is_empty() {
        conn.execute("DELETE FROM note_history_deltas WHERE id = ?1", params![id])
    } else {
        conn.execute(
            "UPDATE note_history_deltas SET delta_patch = ?1 WHERE id = ?2",
            params![rewritten, id],
        )
    };
    result.map(|_| ()).map_err(|e| e.to_string())
}

/// The text of a version: the newest for `None`, the original for `Some(0)`.
pub fn reconstruct_note_version(
    conn: &Connection,
    note_path: &str,
    version_id: Option<i64>,
) -> Result<String, String> {
    let patch = match version_id {
        Some(0) => None,
        Some(id) => Some(
            delta_patch(conn, note_path, id)?
                .ok_or_else(|| "This version is no longer in the history.".to_string())?,
        ),
        None => conn
            .query_row(
                "SELECT delta_patch FROM note_history_deltas WHERE note_path = ?1 ORDER BY id DESC LIMIT 1",
                params![note_path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?,
    };
    match patch {
        Some(patch) => Ok(patch_text(&patch)),
        None => base_text(conn, note_path)?
            .ok_or_else(|| format!("No history base found for note: {note_path}")),
    }
}

/// A version's text and, against `current`, what differs. Line endings are not
/// counted as a difference there.
pub fn version_text(
    conn: &Connection,
    note_path: &str,
    version_id: Option<i64>,
    current: Option<&str>,
) -> Result<VersionText, String> {
    let content = reconstruct_note_version(conn, note_path, version_id)?;
    let changes = current.map(|current| {
        generate_patch(&current.replace("\r\n", "\n"), &content.replace("\r\n", "\n"))
    });
    Ok(VersionText { content, changes })
}

fn fingerprint<'a>(lines: impl Iterator<Item = &'a str>) -> (u64, usize) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut size = 0;
    for (index, line) in lines.enumerate() {
        size += line.len() + usize::from(index > 0);
        line.hash(&mut hasher);
    }
    (hasher.finish(), size)
}

/// The versions of a note, oldest first, without their text.
pub fn list_versions(conn: &Connection, note_path: &str) -> Result<Vec<VersionInfo>, String> {
    let base: Option<(String, String)> = conn
        .query_row(
            "SELECT original_content, created_at FROM note_history_base WHERE note_path = ?1",
            params![note_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((original, created_at)) = base else {
        return Ok(Vec::new());
    };
    let mut previous = fingerprint(split_lines(&original).into_iter());
    let mut versions = vec![VersionInfo {
        version_id: None,
        created_at,
        added: 0,
        removed: 0,
        size: original.len(),
    }];
    let mut statement = conn
        .prepare_cached(
            "SELECT id, delta_patch, created_at FROM note_history_deltas WHERE note_path = ?1 ORDER BY id",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = statement.query(params![note_path]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let patch = row
            .get_ref(1)
            .map_err(|e| e.to_string())?
            .as_str()
            .map_err(|e| e.to_string())?;
        let this = fingerprint(patch_lines(patch));
        // Earlier releases stored unchanged notes again and again.
        if this == previous {
            continue;
        }
        previous = this;
        versions.push(VersionInfo {
            version_id: Some(row.get(0).map_err(|e| e.to_string())?),
            created_at: row.get(2).map_err(|e| e.to_string())?,
            added: patch.split('\n').filter(|l| l.starts_with('+')).count(),
            removed: patch.split('\n').filter(|l| l.starts_with('-')).count(),
            size: this.1,
        });
    }
    Ok(versions)
}

/// Deletes version-history rows older than `retention_days` days (both the
/// delta chain and base snapshots that outlived every delta). `0` keeps
/// everything — the default, so history is never purged automatically unless
/// the user opts in via the `system.versionRetentionDays` setting. Returns the
/// number of rows removed.
pub fn purge_expired_history(conn: &Connection, retention_days: u64) -> Result<usize, String> {
    if retention_days == 0 {
        return Ok(0);
    }
    let cutoff = format!("-{} days", retention_days);
    atomically(conn, || {
        // Notes that lose some versions but not all: the first one left is
        // compared with the original from now on.
        let mut statement = conn
            .prepare(
                "SELECT note_path, MIN(id) FROM note_history_deltas
                 WHERE created_at >= datetime('now', ?1)
                   AND note_path IN (SELECT note_path FROM note_history_deltas
                                     WHERE created_at < datetime('now', ?1))
                 GROUP BY note_path",
            )
            .map_err(|e| e.to_string())?;
        let first_left = statement
            .query_map(params![cutoff], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let deltas = conn
            .execute(
                "DELETE FROM note_history_deltas
                 WHERE created_at < datetime('now', ?1)",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        // Purge base snapshots that are both older than the cutoff AND have no
        // surviving deltas (a base is still the newest point of a live timeline,
        // so we must not delete it just for being old while deltas remain).
        let bases = conn
            .execute(
                "DELETE FROM note_history_base
                 WHERE created_at < datetime('now', ?1)
                   AND NOT EXISTS (
                       SELECT 1 FROM note_history_deltas d
                       WHERE d.note_path = note_history_base.note_path
                   )",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        for (note_path, id) in first_left {
            rebase(conn, &note_path, id, None)?;
        }
        Ok(deltas + bases)
    })
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

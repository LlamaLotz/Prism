use super::*;

const PATH: &str = "/vault/note.md";

fn open() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    // As `db.rs` creates them.
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE note_history_base (
             note_path TEXT PRIMARY KEY,
             original_content TEXT NOT NULL,
             created_at DATETIME DEFAULT CURRENT_TIMESTAMP
         );
         CREATE TABLE note_history_deltas (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             note_path TEXT NOT NULL,
             delta_patch TEXT NOT NULL,
             created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
             FOREIGN KEY (note_path) REFERENCES note_history_base(note_path) ON DELETE CASCADE
         );
         CREATE INDEX idx_note_history_deltas_path_id ON note_history_deltas(note_path, id ASC);",
    )
    .unwrap();
    conn
}

fn record(conn: &Connection, text: &str) -> Option<i64> {
    record_note_version(conn, PATH, text).unwrap()
}

fn texts(conn: &Connection) -> Vec<String> {
    list_versions(conn, PATH)
        .unwrap()
        .iter()
        .map(|v| reconstruct_note_version(conn, PATH, Some(v.version_id.unwrap_or(0))).unwrap())
        .collect()
}

fn count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM note_history_deltas", [], |r| r.get(0))
        .unwrap()
}

/// How the previous release rebuilt a version: every patch in order, on
/// `str::lines`.
fn previous_release_reads(conn: &Connection) -> String {
    let mut text = base_text(conn, PATH).unwrap().unwrap();
    let mut statement = conn
        .prepare("SELECT delta_patch FROM note_history_deltas ORDER BY id")
        .unwrap();
    for patch in statement.query_map([], |r| r.get::<_, String>(0)).unwrap() {
        let patch = patch.unwrap();
        if patch.trim().is_empty() {
            continue;
        }
        let mut old: Vec<&str> = text.lines().collect();
        old.reverse();
        let mut new = Vec::new();
        for line in patch.lines().filter(|l| !l.is_empty()) {
            let (mark, value) = line.split_at(1);
            match mark {
                " " => new.push(old.pop().filter(|o| *o == value).unwrap_or(value)),
                "+" => new.push(value),
                _ => {
                    old.pop();
                }
            }
        }
        text = new.join("\n");
    }
    text
}

#[test]
fn versions_survive_far_more_than_fifty_changes() {
    let conn = open();
    for i in 0..=120 {
        record(&conn, &format!("v{i}\n"));
    }
    let all = texts(&conn);
    assert_eq!(all.len(), 121);
    assert_eq!(all[0], "v0\n");
    assert_eq!(all[60], "v60\n");
    assert_eq!(all[120], "v120\n");
}

#[test]
fn unchanged_text_is_not_a_version() {
    let conn = open();
    for text in ["a\nb\n", "a\r\nb\r\n", "", "\n\n"] {
        let path = format!("/vault/{}", text.len());
        for _ in 0..60 {
            assert_eq!(record_note_version(&conn, &path, text).unwrap(), None);
        }
    }
    assert_eq!(count(&conn), 0);
}

#[test]
fn every_text_comes_back_byte_for_byte() {
    let conn = open();
    let all = [
        "# Title\n\nBody\n",
        "# Title\r\n\r\nBody\r\n",
        "# Title\r\n\r\nBody 🦀 日本 é\r\n",
        "",
        "\n",
        "\n\n\n",
        "one",
        "one\n",
        "one\n\ntwo\n",
        "one\n\n\ntwo\n",
        "- list\n+ plus\n  indented\n\t\n",
        "",
        "again",
    ];
    for text in all {
        record(&conn, text);
    }
    assert_eq!(texts(&conn), all);
    assert_eq!(reconstruct_note_version(&conn, PATH, None).unwrap(), "again");
}

#[test]
fn an_empty_original_is_kept() {
    let conn = open();
    record(&conn, "");
    assert_eq!(texts(&conn), [""]);
    record(&conn, "first\n");
    let versions = list_versions(&conn, PATH).unwrap();
    assert_eq!((versions[1].added, versions[1].removed, versions[1].size), (2, 0, 6));
}

#[test]
fn blank_line_changes_are_versions_with_true_counts() {
    let conn = open();
    record(&conn, "a\nb\n");
    record(&conn, "a\n\nb\n");
    record(&conn, "a\n\nb\n\n\n");
    let versions = list_versions(&conn, PATH).unwrap();
    assert_eq!(versions.len(), 3);
    assert_eq!((versions[1].added, versions[1].removed), (1, 0));
    assert_eq!((versions[2].added, versions[2].removed), (2, 0));
}

#[test]
fn line_counts_see_repeated_lines() {
    let conn = open();
    record(&conn, "x\ny\n");
    record(&conn, "x\nx\nx\ny\n");
    let last = list_versions(&conn, PATH).unwrap().pop().unwrap();
    assert_eq!((last.added, last.removed), (2, 0));
}

#[test]
fn reads_histories_of_the_previous_release() {
    let conn = open();
    // Written by the previous release: no final newlines, and an unchanged
    // note stored again.
    conn.execute(
        "INSERT INTO note_history_base(note_path,original_content) VALUES (?1,'# A\nold\n')",
        [PATH],
    )
    .unwrap();
    for patch in [" # A\n-old\n+new", " # A\n new", " # A\n new\n+more"] {
        conn.execute(
            "INSERT INTO note_history_deltas(note_path,delta_patch) VALUES (?1,?2)",
            params![PATH, patch],
        )
        .unwrap();
    }
    assert_eq!(texts(&conn), ["# A\nold\n", "# A\nnew", "# A\nnew\nmore"]);
    assert_eq!(record(&conn, "# A\nnew\nmore"), None);
    record(&conn, "# A\nnew\nmore\n");
    assert_eq!(texts(&conn).len(), 4);
}

#[test]
fn the_previous_release_reads_new_histories() {
    let conn = open();
    for text in ["# A\n\nbody\n", "# A\n\nbody 2\nmore\n", "", "back\n\n", "# B\n"] {
        record(&conn, text);
        assert_eq!(previous_release_reads(&conn), text);
    }
}

#[test]
fn a_patch_rebuilds_its_version_alone() {
    let conn = open();
    for text in ["a\n", "a\nb\n", "a\nb\nc\n"] {
        record(&conn, text);
    }
    conn.execute("DELETE FROM note_history_deltas WHERE id = 1", []).unwrap();
    assert_eq!(reconstruct_note_version(&conn, PATH, Some(2)).unwrap(), "a\nb\nc\n");
}

/// Versions at the given ages in seconds, oldest first.
fn aged(conn: &Connection, ages: &[i64]) -> i64 {
    let now = now_seconds(conn).unwrap();
    record(conn, "original\n");
    let oldest = ages.first().copied().unwrap_or(0) + DAY;
    conn.execute(
        "UPDATE note_history_base SET created_at = datetime(?1, 'unixepoch')",
        [now - oldest],
    )
    .unwrap();
    let mut before = "original\n".to_string();
    for (i, age) in ages.iter().enumerate() {
        let text = format!("original\nversion {i}\n");
        conn.execute(
            "INSERT INTO note_history_deltas(note_path,delta_patch,created_at)
             VALUES (?1,?2,datetime(?3,'unixepoch'))",
            params![PATH, generate_patch(&before, &text), now - age],
        )
        .unwrap();
        before = text;
    }
    now
}

#[test]
fn old_versions_are_thinned_and_never_all_deleted() {
    let conn = open();
    // 300 versions spread over two years.
    let ages: Vec<i64> = (0..300).rev().map(|i| i * (730 * DAY / 300) + 60).collect();
    let now = aged(&conn, &ages);
    thin_history(&conn, PATH, now, MAX_NOTE_HISTORY_BYTES).unwrap();
    let kept = list_versions(&conn, PATH).unwrap();
    // Older than a year: one per week, the rest is at most one per day already.
    assert!(kept.len() > 180 && kept.len() < 240, "{}", kept.len());
    assert_eq!(texts(&conn)[0], "original\n");
    assert_eq!(texts(&conn).last().unwrap(), "original\nversion 299\n");
    // Counts are against the version now before.
    assert!(kept[1..].iter().all(|v| v.added == 1 && v.removed <= 1));
    thin_history(&conn, PATH, now, MAX_NOTE_HISTORY_BYTES).unwrap();
    assert_eq!(list_versions(&conn, PATH).unwrap().len(), kept.len());
}

#[test]
fn a_day_is_kept_whole_up_to_its_limit_and_an_hour_once_a_week() {
    let conn = open();
    // 10 in one hour three days ago, 250 in the last day.
    let now_ages: Vec<i64> = (0..10)
        .map(|i| 3 * DAY - i)
        .chain((0..250).rev().map(|i| i * 60 + 1))
        .collect();
    let now = aged(&conn, &now_ages);
    thin_history(&conn, PATH, now, MAX_NOTE_HISTORY_BYTES).unwrap();
    let versions = list_versions(&conn, PATH).unwrap();
    let recent = MAX_RECENT_VERSIONS as i64;
    // The 50 past the limit cover at most six hours; the old hour, at most two.
    assert!(count(&conn) >= recent + 1 && count(&conn) <= recent + 8, "{}", count(&conn));
    assert_eq!(versions.len() as i64, count(&conn) + 1);
}

#[test]
fn the_size_cap_thins_old_dense_versions_first() {
    let conn = open();
    // Three versions a minute apart among others hours apart, all of today.
    let cluster = 10 * HOUR;
    let now = aged(&conn, &[23 * HOUR, cluster, cluster - 60, cluster - 120, 3 * HOUR, 500]);
    let bytes: i64 = conn
        .query_row("SELECT SUM(octet_length(delta_patch)) FROM note_history_deltas", [], |r| r.get(0))
        .unwrap();
    thin_history(&conn, PATH, now, bytes as u64 - 1).unwrap();
    let left = texts(&conn);
    assert_eq!(left.len(), 6, "{left:?}");
    assert!(
        !left.contains(&"original\nversion 1\n".to_string())
            || !left.contains(&"original\nversion 2\n".to_string()),
        "{left:?}"
    );
    thin_history(&conn, PATH, now, 1).unwrap();
    assert_eq!(texts(&conn), ["original\n", "original\nversion 5\n"]);
}

#[test]
fn recording_thins_in_the_same_transaction() {
    let conn = open();
    aged(&conn, &[400 * DAY + 100, 400 * DAY + 50]);
    record(&conn, "newest\n");
    assert_eq!(texts(&conn), ["original\n", "original\nversion 1\n", "newest\n"]);
    // Inside a caller's transaction too.
    let tx = conn.unchecked_transaction().unwrap();
    record(&tx, "inside\n");
    tx.rollback().unwrap();
    assert_eq!(texts(&conn).last().unwrap(), "newest\n");
}

#[test]
fn queries_by_note_use_the_index() {
    let conn = open();
    for sql in [
        "SELECT delta_patch FROM note_history_deltas WHERE note_path = 'a' ORDER BY id DESC LIMIT 1",
        "SELECT id, octet_length(delta_patch) FROM note_history_deltas WHERE note_path = 'a' ORDER BY id",
    ] {
        let plan: String = conn
            .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |r| r.get(3))
            .unwrap();
        assert!(plan.contains("idx_note_history_deltas_path_id"), "{plan}");
    }
}

#[test]
fn a_rewritten_large_note_is_quick_and_replaces_the_changed_part() {
    let old: String = (0..12_000).map(|i| format!("old line {i} of a large note, padded\n")).collect();
    let new: String = (0..12_000).map(|i| format!("new line {i} of a large note, padded\n")).collect();
    assert!(old.len() < MAX_HISTORY_NOTE_BYTES && old.len() > 400_000);
    let started = std::time::Instant::now();
    let patch = generate_patch(&old, &new);
    assert!(started.elapsed().as_millis() < 2000, "{:?}", started.elapsed());
    assert_eq!(patch_text(&patch), new);
    // Only the final newline is shared.
    assert_eq!(patch.split('\n').filter(|l| l.starts_with('+')).count(), 12_000);
}

#[test]
fn the_diff_is_minimal_for_small_edits() {
    // A fixed pseudo-random walk over small texts, checked against the longest
    // common subsequence.
    let mut seed = 7u64;
    let mut next = move |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for _ in 0..2000 {
        let mut text = || -> String {
            let n = next(9);
            (0..n).map(|_| ["a", "b", "c", ""][next(4) as usize]).collect::<Vec<_>>().join("\n")
        };
        let (old, new) = (text(), text());
        let (a, b) = (split_lines(&old), split_lines(&new));
        let ops = diff(&a, &b);
        let from: Vec<_> = ops.iter().filter_map(|o| match o { Op::Equal(l) | Op::Delete(l) => Some(*l), _ => None }).collect();
        let to: Vec<_> = ops.iter().filter_map(|o| match o { Op::Equal(l) | Op::Insert(l) => Some(*l), _ => None }).collect();
        assert_eq!((from, to), (a.clone(), b.clone()), "{old:?} {new:?}");
        let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
        for i in 0..a.len() {
            for j in 0..b.len() {
                lcs[i + 1][j + 1] = if a[i] == b[j] { lcs[i][j] + 1 } else { lcs[i][j + 1].max(lcs[i + 1][j]) };
            }
        }
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Equal(_))).count(), lcs[a.len()][b.len()], "{old:?} {new:?}");
    }
}

#[test]
fn comparing_with_the_current_note_ignores_line_endings() {
    let conn = open();
    record(&conn, "a\r\nb\r\n");
    let same = version_text(&conn, PATH, Some(0), Some("a\nb\n")).unwrap();
    assert_eq!(same.changes.as_deref(), Some(""));
    let other = version_text(&conn, PATH, Some(0), Some("a\nc\n")).unwrap();
    assert_eq!(other.changes.as_deref(), Some(" a\n-c\n+b\n "));
    assert_eq!(other.content, "a\r\nb\r\n");
    assert!(version_text(&conn, PATH, Some(99), None).is_err());
}

#[test]
fn purging_old_versions_keeps_the_rest_and_their_counts() {
    let conn = open();
    aged(&conn, &[100 * DAY, 90 * DAY, 60]);
    assert_eq!(purge_expired_history(&conn, 30).unwrap(), 2);
    let versions = list_versions(&conn, PATH).unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!((versions[1].added, versions[1].removed), (1, 0));
    assert_eq!(purge_expired_history(&conn, 0).unwrap(), 0);
}

#[test]
fn purging_removes_a_note_whose_whole_history_expired() {
    let conn = open();
    aged(&conn, &[100 * DAY]);
    assert_eq!(purge_expired_history(&conn, 30).unwrap(), 2);
    assert!(list_versions(&conn, PATH).unwrap().is_empty());
}

#[test]
fn test_patch_generate_and_apply() {
    let old_text = "Line 1\nLine 2\nLine 3";
    let new_text = "Line 1\nLine 2 Modified\nLine 3\nLine 4";

    let patch = generate_patch(old_text, new_text);
    assert!(!patch.is_empty());

    assert_eq!(patch_text(&patch), new_text);
}

#[test]
fn test_delta_history_engine_sqlite() {
    let conn = open();

    let path = "/vault/test.md";

    // Step 1: Base recording
    let d1 = record_note_version(&conn, path, "Version 1\nHello World").unwrap();
    assert_eq!(d1, None);

    // Step 2: No change -> no delta
    let d2 = record_note_version(&conn, path, "Version 1\nHello World").unwrap();
    assert_eq!(d2, None);

    // Step 3: Change -> Delta 1
    let d3 = record_note_version(&conn, path, "Version 2\nHello World\nLine 3").unwrap();
    assert_eq!(d3, Some(1));

    // Step 4: Change -> Delta 2
    let d4 = record_note_version(&conn, path, "Version 3\nHello Universe\nLine 3").unwrap();
    assert_eq!(d4, Some(2));

    // Reconstruct latest
    let latest = reconstruct_note_version(&conn, path, None).unwrap();
    assert_eq!(latest, "Version 3\nHello Universe\nLine 3");

    // Reconstruct at Delta 1
    let at_d1 = reconstruct_note_version(&conn, path, Some(1)).unwrap();
    assert_eq!(at_d1, "Version 2\nHello World\nLine 3");

    // Reconstruct base (before Delta 1, e.g., target_delta_id = 0)
    let at_base = reconstruct_note_version(&conn, path, Some(0)).unwrap();
    assert_eq!(at_base, "Version 1\nHello World");
}

#[test]
fn test_purge_expired_history() {
    let conn = open();

    // Fresh note: everything kept.
    conn.execute(
        "INSERT INTO note_history_base (note_path, original_content, created_at)
         VALUES ('fresh', 'v0', datetime('now'))",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO note_history_deltas (note_path, delta_patch, created_at)
         VALUES ('fresh', '+v1', datetime('now'))",
        [],
    )
    .unwrap();

    // Old note with only old deltas: fully purged.
    conn.execute(
        "INSERT INTO note_history_base (note_path, original_content, created_at)
         VALUES ('old', 'v0', datetime('now', '-100 days'))",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO note_history_deltas (note_path, delta_patch, created_at)
         VALUES ('old', '+v1', datetime('now', '-100 days'))",
        [],
    )
    .unwrap();

    // Old base with a FRESH delta: base must survive (still the newest
    // point of a live timeline).
    conn.execute(
        "INSERT INTO note_history_base (note_path, original_content, created_at)
         VALUES ('mixed', 'v0', datetime('now', '-100 days'))",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO note_history_deltas (note_path, delta_patch, created_at)
         VALUES ('mixed', '+v1', datetime('now'))",
        [],
    )
    .unwrap();

    let removed = purge_expired_history(&conn, 30).unwrap();
    // 'old' delta + 'old' base are purged; 'mixed' base survives (fresh
    // delta), 'fresh' rows survive.
    assert_eq!(removed, 2);

    let bases: i64 = conn
        .query_row("SELECT COUNT(*) FROM note_history_base", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bases, 2, "fresh + mixed bases must survive");
    let deltas: i64 = conn
        .query_row("SELECT COUNT(*) FROM note_history_deltas", [], |r| r.get(0))
        .unwrap();
    assert_eq!(deltas, 2, "fresh + mixed deltas must survive");

    // retention_days == 0 keeps everything.
    let removed_zero = purge_expired_history(&conn, 0).unwrap();
    assert_eq!(removed_zero, 0);
}

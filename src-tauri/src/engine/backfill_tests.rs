use std::cell::{Cell, RefCell};

use super::*;
use crate::db::Database;

struct Fake<'a> {
    conn: &'a Connection,
    embedded: RefCell<Vec<String>>,
    /// Calls of `wait` left before `blocked` clears; negative never blocks.
    blocked_for: Cell<i32>,
    cancel_after: Cell<usize>,
    /// Checks that find the database busy once two notes are embedded.
    busy_checks: Cell<usize>,
    attempts: RefCell<Vec<String>>,
    events: RefCell<Vec<EmbeddingProgress>>,
    /// Runs when a note is embedded (its name) and on every wait ("wait").
    on: Option<Box<dyn Fn(&str) + 'a>>,
    cancel_when: Option<std::rc::Rc<Cell<bool>>>,
    pausable: RefCell<Vec<bool>>,
    readied: Cell<usize>,
}

impl<'a> Fake<'a> {
    fn new(conn: &'a Connection) -> Self {
        Fake {
            conn,
            embedded: RefCell::new(Vec::new()),
            blocked_for: Cell::new(-1),
            cancel_after: Cell::new(usize::MAX),
            busy_checks: Cell::new(0),
            attempts: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
            on: None,
            cancel_when: None,
            pausable: RefCell::new(Vec::new()),
            readied: Cell::new(0),
        }
    }

    fn names(&self) -> Vec<String> {
        self.embedded.borrow().clone()
    }
}

impl Host for Fake<'_> {
    fn check(&self) -> Result<(), String> {
        if self.cancel_when.as_ref().is_some_and(|c| c.get())
            || self.embedded.borrow().len() >= self.cancel_after.get()
        {
            return Err("Operation cancelled".into());
        }
        if self.busy_checks.get() > 0 && self.embedded.borrow().len() >= 2 {
            self.busy_checks.set(self.busy_checks.get() - 1);
            return Err("STORAGE_ERROR: database is locked".into());
        }
        Ok(())
    }

    fn ready(&self) -> Result<(), String> {
        self.readied.set(self.readied.get() + 1);
        Ok(())
    }

    fn embed(&self, path: &str, content: &str, pausable: bool) -> Result<(), String> {
        self.pausable.borrow_mut().push(pausable);
        let stem = std::path::Path::new(path).file_stem().unwrap();
        self.attempts.borrow_mut().push(stem.to_string_lossy().into_owned());
        if let Some(on) = &self.on {
            on(&stem.to_string_lossy());
        }
        if content == "bad" {
            return Err("model refused".into());
        }
        if content.starts_with("busy") {
            let left: u32 = content[4..].parse().unwrap();
            if left > 0 {
                std::fs::write(path, format!("busy{}", left - 1)).unwrap();
                return Err("database is locked".into());
            }
        }
        if content == "renamed" {
            std::fs::remove_file(path).unwrap();
            self.conn
                .execute(
                    "UPDATE knowledge_notes SET path=path||'.new' WHERE path=?1",
                    params![path],
                )
                .unwrap();
            return Err("FOREIGN KEY constraint failed".into());
        }
        for kind in ["note", "block"] {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO knowledge_embedding_provenance(path,kind,hash,model)
                     VALUES (?1,?2,(SELECT hash FROM knowledge_notes WHERE path=?1),?3)",
                    params![path, kind, gemma::MODEL_SIGNATURE],
                )
                .unwrap();
        }
        let name = std::path::Path::new(path).file_stem().unwrap();
        self.embedded
            .borrow_mut()
            .push(name.to_string_lossy().into_owned());
        Ok(())
    }

    fn blocked(&self) -> Option<String> {
        (self.blocked_for.get() > 0).then(|| "busy".to_string())
    }

    fn wait(&self) -> Result<(), String> {
        self.blocked_for.set(self.blocked_for.get() - 1);
        if let Some(on) = &self.on {
            on("wait");
        }
        Ok(())
    }

    fn emit(&self, progress: &EmbeddingProgress) {
        self.events.borrow_mut().push(progress.clone());
    }
}

struct Setup {
    db: Database,
    dir: tempfile::TempDir,
    vault: String,
}

impl Setup {
    fn new() -> Self {
        let db = Database::open(":memory:").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let vault = crate::knowledge::vault(&db.conn, dir.path()).unwrap();
        Setup { db, dir, vault }
    }

    /// `content` of `None` leaves the file missing.
    fn note(&self, name: &str, updated: i64, content: Option<&str>) -> String {
        let file = self.dir.path().join(format!("{name}.md"));
        if let Some(content) = content {
            std::fs::write(&file, content).unwrap();
        }
        let path = file.to_string_lossy().into_owned();
        self.db
            .conn
            .execute(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,updated_at)
                 VALUES (?1,?2,?1,?1,'hash',?3)",
                params![path, self.vault, updated],
            )
            .unwrap();
        path
    }
}

#[test]
fn a_busy_database_or_a_renamed_note_is_not_a_failed_note() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("once", 30, Some("busy1"));
    setup.note("renamed", 20, Some("renamed"));
    setup.note("stuck", 10, Some("busy99"));

    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 1);
    assert_eq!(host.names(), ["once"]);
    let last = host.events.borrow().last().cloned().unwrap();
    assert_eq!(last.failed_notes, 0);
}

#[test]
fn the_model_is_only_asked_for_when_a_note_needs_embedding() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("a", 10, Some("text"));
    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 1);
    assert_eq!(host.readied.get(), 1);

    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 0);
    assert_eq!(host.readied.get(), 0, "nothing pending, no model");
}

/// The open-note slot is process wide, so these run as one test.
#[test]
fn backfill_orders_skips_pauses_and_resumes() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("old", 10, Some("text"));
    let opened_note = setup.note("open", 5, Some("text"));
    setup.note("recent", 30, Some("text"));
    setup.note("missing", 25, None);
    setup.note("refused", 20, Some("bad"));
    note_opened(&opened_note);

    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 3);
    assert_eq!(host.names(), ["open", "recent", "old"]);
    let last = host.events.borrow().last().cloned().unwrap();
    assert_eq!(last.state, "idle");
    // The note with no file is gone, not failed.
    assert_eq!(
        (last.embedded_notes, last.total_notes, last.failed_notes),
        (3, 5, 1)
    );

    // A restart redoes only what failed.
    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 0);
    assert!(host.names().is_empty());

    // Small backlogs run at once even while blocked.
    setup.note("late", 40, Some("text"));
    let host = Fake::new(conn);
    host.blocked_for.set(5);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 1);
    assert!(host.events.borrow().iter().all(|e| e.state != "paused"));

    // A large one waits, reports why, then continues page by page.
    conn.execute_batch("BEGIN").unwrap();
    for i in 0..600 {
        setup.note(&format!("bulk{i:03}"), 100 + i, Some("text"));
    }
    conn.execute_batch("COMMIT").unwrap();
    let host = Fake::new(conn);
    host.blocked_for.set(3);
    host.cancel_after.set(10);
    assert!(
        run(conn, &setup.vault, &host).is_err(),
        "cancellation stops it"
    );
    assert!(host
        .events
        .borrow()
        .iter()
        .any(|e| e.state == "paused" && e.reason.as_deref() == Some("busy")));
    assert_eq!(host.names()[0], "bulk599", "newest first");

    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 590);
    let mut names = host.names();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 590, "nothing is embedded twice");
}

fn failed_after(host: &Fake) -> u64 {
    host.events.borrow().last().unwrap().failed_notes
}

#[test]
fn a_note_whose_file_is_missing_is_not_a_failed_note() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    // Deleted outside Prism, or by a folder delete that has not hidden it yet.
    setup.note("gone", 20, None);
    setup.note("there", 10, Some("text"));
    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 1);
    assert_eq!(failed_after(&host), 0);
}

#[test]
fn the_notes_of_a_folder_being_deleted_are_passed_over() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    for folder in ["removing", "asked"] {
        std::fs::create_dir(setup.dir.path().join(folder)).unwrap();
    }
    setup.note(&format!("removing{}a", std::path::MAIN_SEPARATOR), 30, Some("text"));
    setup.note(&format!("asked{}b", std::path::MAIN_SEPARATOR), 20, Some("text"));
    setup.note("kept", 10, Some("text"));
    let _deleting = crate::purge::Deleting::new(&setup.dir.path().join("removing"));
    let asked = setup.dir.path().join("asked").to_string_lossy().into_owned();
    crate::purge::request(conn, &setup.vault, &asked).unwrap();
    let host = Fake::new(conn);
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 1);
    assert_eq!(host.names(), ["kept"]);
    assert_eq!(failed_after(&host), 0);
}

#[test]
fn a_run_stops_when_the_vault_folder_is_not_there() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    for i in 0..5 {
        setup.note(&format!("n{i}"), i, Some("text"));
    }
    std::fs::remove_dir_all(setup.dir.path()).unwrap();
    let host = Fake::new(conn);
    assert!(run(conn, &setup.vault, &host).is_err());
    assert_eq!(failed_after(&host), 0);
}

#[test]
fn a_database_busy_for_longer_delays_the_run_instead_of_ending_it() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("a", 40, Some("text"));
    setup.note("refused", 30, Some("bad"));
    setup.note("b", 20, Some("text"));
    setup.note("c", 10, Some("text"));
    let host = Fake::new(conn);
    // The run's own check, and then the ones asking whether it is still wanted.
    host.busy_checks.set(3);
    assert_eq!(run_patiently(conn, &setup.vault, &host).unwrap(), 3);
    assert_eq!(host.names(), ["a", "b", "c"]);
    assert_eq!(*host.attempts.borrow(), ["a", "refused", "b", "c"]);
    assert_eq!(failed_after(&host), 1);
}

#[test]
fn large_vaults_answer_progress_from_stored_totals() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    let model = gemma::MODEL_SIGNATURE;
    for i in 0..3 {
        setup.note(&format!("n{i}"), i, None);
    }
    let quick = |count_now| quick_totals(conn, &setup.vault, model, count_now).unwrap();
    assert_eq!(quick(10), (Some((0, 3)), false), "a small vault is counted");
    assert_eq!(quick(2), (None, true), "a large one is not");
    store_totals(conn, &setup.vault, (1, 2)).unwrap();
    assert_eq!(quick(2), (Some((1, 2)), false));
    conn.execute("UPDATE maintenance_state SET updated_at=0", [])
        .unwrap();
    assert_eq!(quick(2), (Some((1, 2)), true), "old totals are recounted");
}

#[test]
fn backfill_queries_use_indexes() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    let scope = crate::engine::vectors::Scope {
        root: String::new(),
        model: None,
        dims: 4,
    };
    // Creates the engine's indexes.
    crate::engine::vectors::VectorIndex::in_memory(conn, scope).unwrap();
    for sql in [page_sql(), open_note_sql()] {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
        let lines: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(nulls), |r| r.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(lines.iter().all(|l| !l.starts_with("SCAN")), "{lines:?}");
        assert!(
            lines.iter().all(|l| !l.contains("TEMP B-TREE")),
            "{lines:?}"
        );
    }
}

#[test]
#[ignore = "measurement: run in release with --nocapture"]
fn counting_progress_over_a_million_notes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("vault.db").to_str().unwrap()).unwrap();
    let vault = crate::knowledge::vault(&db.conn, dir.path()).unwrap();
    let c = &db.conn;
    c.execute_batch("BEGIN").unwrap();
    for i in 0..1_000_000 {
        let path = format!("{}/folder{:03}/note-{i:07}.md", dir.path().display(), i % 1000);
        c.prepare_cached(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES (?1,?2,?1,?1,'hash')",
        )
        .unwrap()
        .execute(params![path, vault])
        .unwrap();
        for kind in ["note", "block_i8"] {
            c.prepare_cached(
                "INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) VALUES (?1,?2,'hash',?3)",
            )
            .unwrap()
            .execute(params![path, kind, gemma::MODEL_SIGNATURE])
            .unwrap();
        }
    }
    c.execute_batch("COMMIT").unwrap();
    for _ in 0..3 {
        let started = Instant::now();
        let counted = counts(c, &vault, gemma::MODEL_SIGNATURE).unwrap();
        println!("progress counts {counted:?} in {:?}", started.elapsed());
    }
}

#[test]
fn only_a_more_urgent_job_of_the_same_slot_interrupts_a_note() {
    let conn = Database::open(":memory:").unwrap().conn;
    let waits = || urgent_job_waits(&conn).unwrap();
    let job = |id: &str, kind: &str, priority: i64, state: &str| {
        conn.execute(
            "INSERT INTO knowledge_jobs(id,vault_id,kind,dedup,priority,state,payload)
             VALUES(?1,'v',?2,?1,?3,?4,'{}')",
            params![id, kind, priority, state],
        )
        .unwrap();
    };
    conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    job("backfill", "EMBED_BACKFILL", 0, "running");
    job("done", "EMBED", 10, "succeeded");
    job("import", "DOCUMENT_IMPORT", 10, "queued");
    job("asked", "RESEARCH", 60, "queued");
    assert!(!waits());
    job("saved", "EMBED", 10, "queued");
    assert!(waits());
}

fn last(host: &Fake) -> EmbeddingProgress {
    host.events.borrow().last().cloned().unwrap()
}

fn index_state(setup: &Setup, state: &str) {
    crate::vault_tree::set_first_index_state(&setup.db.conn, &setup.vault, state).unwrap();
}

/// `updated_at` of a note written now.
const NOW: i64 = 4_000_000_000;

#[test]
fn a_run_started_during_a_first_index_embeds_what_is_indexed_afterwards() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    index_state(&setup, "running");
    setup.note("first", 10, Some("text"));
    let waits = Cell::new(0);
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(|event: &str| {
        if event != "wait" {
            return;
        }
        waits.set(waits.get() + 1);
        match waits.get() {
            1 => {
                for name in ["second", "third"] {
                    setup.note(name, NOW, Some("text"));
                }
            }
            3 => index_state(&setup, "done"),
            _ => {}
        }
    }));
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 3);
    let waiting: Vec<_> = host
        .events
        .borrow()
        .iter()
        .filter(|e| e.state == "paused")
        .map(|e| (e.reason.clone().unwrap(), e.total_notes))
        .collect();
    assert!(waiting.contains(&("Waiting until all notes are indexed.".into(), 3)), "{waiting:?}");
    let end = last(&host);
    assert_eq!((end.embedded_notes, end.total_notes), (3, 3));
}

#[test]
fn the_open_note_is_embedded_while_the_first_index_runs_and_cancel_ends_the_wait() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    index_state(&setup, "running");
    setup.note("other", 20, Some("text"));
    let open = setup.note("viewed", 10, Some("text"));
    note_opened(&open);
    let waits = Cell::new(0);
    let cancel = std::rc::Rc::new(Cell::new(false));
    let mut host = Fake::new(conn);
    let flag = cancel.clone();
    host.on = Some(Box::new(move |event: &str| {
        if event == "wait" {
            waits.set(waits.get() + 1);
            if waits.get() == 3 {
                flag.set(true);
            }
        }
        assert_ne!(event, "other", "the backlog waits for the index");
    }));
    host.cancel_when = Some(cancel);
    assert!(run(conn, &setup.vault, &host).is_err());
    assert_eq!(host.names(), ["viewed"]);
}

#[test]
fn notes_added_changed_or_removed_during_a_run_are_followed() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    let first = setup.note("a", 30, Some("text"));
    setup.note("b", 20, Some("text"));
    let removed = setup.note("c", 10, Some("text"));
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(|event: &str| {
        if event == "b" {
            setup.note("added", NOW, Some("text"));
            conn.execute(
                "UPDATE knowledge_notes SET hash='new',updated_at=?2 WHERE path=?1",
                params![first, NOW],
            )
            .unwrap();
            conn.execute("UPDATE knowledge_notes SET deleted=1 WHERE path=?1", params![removed])
                .unwrap();
        }
    }));
    run(conn, &setup.vault, &host).unwrap();
    let mut attempts = host.attempts.borrow().clone();
    attempts.sort();
    assert_eq!(attempts, ["a", "a", "added", "b"]);
    let end = last(&host);
    assert_eq!((end.embedded_notes, end.total_notes, end.failed_notes), (3, 3, 0));
}

#[test]
fn a_run_ends_with_notes_that_stay_pending() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("refused", NOW, Some("bad"));
    setup.note("gone", NOW, None);
    setup.note("stuck", NOW, Some("busy99"));
    // The index is behind the file: embedding it leaves the note pending.
    let ahead = setup.note("ahead", NOW, Some("text"));
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(|event: &str| {
        if event == "ahead" {
            conn.execute("UPDATE knowledge_notes SET hash='newer' WHERE path=?1", params![ahead])
                .unwrap();
        }
    }));
    setup.note("fine", NOW, Some("text"));
    run(conn, &setup.vault, &host).unwrap();
    for (name, times) in [("refused", 1), ("gone", 0), ("fine", 1), ("stuck", 1 + BUSY_ROUNDS)] {
        let tried = host.attempts.borrow().iter().filter(|a| *a == name).count();
        assert_eq!(tried, times, "{name}");
    }
    assert!(host.attempts.borrow().iter().filter(|a| *a == "ahead").count() <= 2);
    assert_eq!(last(&host).failed_notes, 1);
}

#[test]
fn long_notes_come_last_and_pause_between_model_runs() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    let text = "word ".repeat(MAX_EMBED_CHARS / 5 + 1);
    setup.note("long", 30, Some(&text));
    setup.note("refused_long", 25, Some(&format!("bad{text}")));
    setup.note("short", 10, Some("text"));
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(|event: &str| {
        if event == "long" {
            setup.note("meanwhile", NOW, Some("text"));
        }
    }));
    assert_eq!(run(conn, &setup.vault, &host).unwrap(), 4);
    let order = host.attempts.borrow().clone();
    assert_eq!(order[0], "short", "{order:?}");
    assert!(order.contains(&"meanwhile".to_string()), "{order:?}");
    for (name, pausable) in order.iter().zip(host.pausable.borrow().iter()) {
        assert_eq!(*pausable, name.ends_with("long"), "{name}");
    }
    assert_eq!(order.len(), 4);
}

#[test]
fn a_long_note_that_fails_does_not_keep_the_run_going() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    let text = "word ".repeat(MAX_EMBED_CHARS / 5 + 1);
    setup.note("refused", NOW, Some("bad"));
    let path = setup.note("huge", NOW, Some(&text));
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(|event: &str| {
        if event == "huge" {
            std::fs::write(&path, "bad").unwrap();
        }
    }));
    run(conn, &setup.vault, &host).unwrap();
    assert_eq!(host.attempts.borrow().len(), 2);
}

#[test]
fn a_pause_waits_until_the_user_is_done_and_says_why_once() {
    let left = Cell::new(3);
    let said = RefCell::new(Vec::new());
    let waits = Cell::new(0);
    pause_while(
        || (left.get() > 0).then(|| "typing".to_string()),
        |reason| said.borrow_mut().push(reason),
        || {
            waits.set(waits.get() + 1);
            left.set(left.get() - 1);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(waits.get(), 3);
    assert_eq!(*said.borrow(), [Some("typing".to_string()), None]);
    let cancelled = pause_while(|| Some("typing".into()), |_| {}, || Err("Operation cancelled".into()));
    assert!(cancelled.is_err());
}

#[test]
fn the_open_note_does_not_pause_for_a_large_backlog() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    for i in 0..(SMALL_BACKLOG + 5) {
        setup.note(&format!("n{i}"), 100 + i as i64, Some("text"));
    }
    let open = setup.note("viewed", 1, Some("text"));
    note_opened(&open);
    let host = Fake::new(conn);
    host.cancel_after.set(2);
    assert!(run(conn, &setup.vault, &host).is_err());
    assert_eq!(host.names()[0], "viewed");
    assert_eq!(*host.pausable.borrow(), [false, true]);
}

#[test]
fn a_note_that_met_a_busy_database_is_retried_after_the_run_starts_again() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("once", 30, Some("busy1"));
    setup.note("a", 20, Some("text"));
    setup.note("b", 10, Some("text"));
    let host = Fake::new(conn);
    // The database stays busy after two notes: the run is started again.
    host.busy_checks.set(2);
    assert_eq!(run_patiently(conn, &setup.vault, &host).unwrap(), 3);
}

#[test]
fn a_long_note_tells_its_sections_and_takes_them_back_when_done() {
    let setup = Setup::new();
    let conn = &setup.db.conn;
    setup.note("long", 10, Some("text"));
    let told: std::rc::Rc<RefCell<Vec<Option<(u64, u64)>>>> = Default::default();
    let heard = told.clone();
    let vault = setup.vault.clone();
    let mut host = Fake::new(conn);
    host.on = Some(Box::new(move |name: &str| {
        if name != "long" {
            return;
        }
        let sent = Cell::new(None);
        let mut say = |done, total| {
            let live = note_section(&vault, done, total, &sent);
            heard.borrow_mut().push(live.map(|p| (p.note_sections_done.unwrap(), p.note_sections_total.unwrap())));
        };
        say(0, FEW_SECTIONS);
        say(0, 40);
        // Too soon to send again, but kept for whoever asks.
        say(1, 40);
        assert_eq!(running().lock().unwrap()[&vault].note_sections_done, Some(1));
        std::thread::sleep(EMIT_EVERY);
        say(2, 40);
    }));
    run(conn, &setup.vault, &host).unwrap();
    assert_eq!(*told.borrow(), [None, Some((0, 40)), None, Some((2, 40))]);
    let end = last(&host);
    assert_eq!((end.note_sections_done, end.note_sections_total), (None, None));
    let sent = serde_json::to_value(&end).unwrap();
    assert!(sent.get("noteSectionsTotal").is_none());
}

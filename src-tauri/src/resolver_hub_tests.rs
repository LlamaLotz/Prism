//! A note that very many others link to: what renaming, moving, deleting and
//! making it again costs each write transaction.

use std::time::{Duration, Instant};

use super::*;
use crate::{db, knowledge};

/// Rows one maintenance transaction may write, whatever it holds.
const ROWS_PER_COMMIT: i64 = 1_500;

struct Hub {
    _dir: tempfile::TempDir,
    conn: Connection,
    vault: String,
    root: PathBuf,
}

impl Hub {
    /// `linkers` notes linking to `a/Hub.md`, a few of them with its folder in
    /// the link.
    fn new(linkers: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("vault");
        std::fs::create_dir_all(&root).unwrap();
        let conn = db::Database::open(dir.path().join("prism.db")).unwrap().conn;
        let vault = knowledge::vault(&conn, &root).unwrap();
        let hub = Self { _dir: dir, conn, vault, root };
        hub.create("a/Hub.md", "body");
        hub.create("a/Other.md", "[[Hub]]");
        hub.conn.execute_batch("BEGIN").unwrap();
        for i in 0..linkers {
            let path = hub.path(&format!("n/{i:05}.md"));
            let (id, block) = (format!("k{i}"), format!("b{i}"));
            let link = if i % 100 == 0 { "a/Hub" } else { "Hub" };
            for (sql, values) in [
                (
                    "INSERT INTO notes(id,title,path,parent_rel) VALUES(?1,?2,?1,'n')",
                    vec![path.clone(), format!("{i:05}")],
                ),
                (
                    "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,updated_at)
                     VALUES(?1,?2,?3,?4,'h',1)",
                    vec![id.clone(), hub.vault.clone(), path.clone(), format!("{i:05}")],
                ),
                (
                    "INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line)
                     VALUES(?1,?2,'x','p','','h',0,1,1)",
                    vec![block.clone(), id.clone()],
                ),
                (
                    "INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES(?1,?2,?3,1)",
                    vec![id.clone(), block.clone(), link.to_string()],
                ),
                (
                    "INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key)
                     VALUES(?1,?2,?3,'hub')",
                    vec![block.clone(), link.to_string(), id.clone()],
                ),
            ] {
                hub.conn
                    .prepare_cached(sql)
                    .unwrap()
                    .execute(rusqlite::params_from_iter(values))
                    .unwrap();
            }
        }
        hub.conn.execute_batch("COMMIT").unwrap();
        mark_edge_targets_ready(&hub.conn, &hub.vault);
        rebuild_resolved_edges(&hub.conn, &hub.vault, &hub.root, None, 2_000).unwrap();
        hub
    }

    fn path(&self, rel: &str) -> String {
        crate::path_util::path_id(&self.root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    }

    fn create(&self, rel: &str, content: &str) {
        let path = self.path(rel);
        let title = Path::new(&path).file_stem().unwrap().to_string_lossy().into_owned();
        db::upsert_note_with_stat(&self.conn, &path, &title, &path, &[], None, None, Some(""))
            .unwrap();
        knowledge::sync(&self.conn, &self.vault, &path, content).unwrap();
    }

    /// A rename or move, as the app records it.
    fn rename(&self, old: &str, new: &str) {
        let (old, new) = (self.path(old), self.path(new));
        let title = Path::new(&new).file_stem().unwrap().to_string_lossy().into_owned();
        knowledge::move_path(&self.conn, &old, &new).unwrap();
        self.conn
            .execute("UPDATE knowledge_notes SET title=?2 WHERE path=?1", params![new, title])
            .unwrap();
        self.conn
            .execute(
                "UPDATE notes SET id=?2,path=?2,title=?3 WHERE id=?1",
                params![old, new, title],
            )
            .unwrap();
        knowledge::bump_vault_revision(&self.conn, &self.vault).unwrap();
    }

    fn delete(&self, rel: &str) {
        let path = self.path(rel);
        knowledge::remove(&self.conn, &path).unwrap();
        self.conn.execute("DELETE FROM notes WHERE id=?1", [&path]).unwrap();
    }

    fn step(&self, build: &mut Option<EdgeBuild>) -> bool {
        rebuild_resolved_edges_step(&self.conn, &self.vault, &self.root, None, 500, build)
            .unwrap()
            .1
    }

    /// Runs maintenance to the end; returns the most rows one transaction wrote
    /// and the longest step.
    fn settle(&self) -> (i64, Duration) {
        let mut build = None;
        let mut longest = Duration::ZERO;
        let rows = rows_per_commit(&self.conn, || loop {
            let started = Instant::now();
            let done = self.step(&mut build);
            longest = longest.max(started.elapsed());
            if done {
                break;
            }
        });
        (rows.into_iter().max().unwrap_or(0), longest)
    }

    fn cache(&self) -> (Vec<(String, String)>, Vec<(String, i64)>) {
        let edges = resolved_edges_for_vault(&self.conn, &self.root).unwrap();
        let degrees = self
            .conn
            .prepare("SELECT note_id,degree FROM graph_node_degree WHERE vault_id=?1 ORDER BY note_id")
            .unwrap()
            .query_map([&self.vault], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        (edges, degrees)
    }

    /// The cache as maintenance left it against one built from nothing.
    fn equals_a_full_build(&self, after: &str) {
        let kept = self.cache();
        set_maintenance_state(&self.conn, &self.vault, "stale", "").unwrap();
        rebuild_resolved_edges(&self.conn, &self.vault, &self.root, None, 2_000).unwrap();
        let built = self.cache();
        for (what, kept, built) in [
            ("edges", format!("{:?}", kept.0), format!("{:?}", built.0)),
            ("degrees", format!("{:?}", kept.1), format!("{:?}", built.1)),
        ] {
            let at = kept.bytes().zip(built.bytes()).position(|(a, b)| a != b);
            let at = at.unwrap_or(kept.len().min(built.len())).saturating_sub(60);
            assert!(
                kept == built,
                "{after}: {what} differ: kept ..{:.200} built ..{:.200}",
                &kept[at..],
                &built[at..]
            );
        }
    }
}

/// Rows written by each transaction of `work`.
fn rows_per_commit(conn: &Connection, work: impl FnOnce()) -> Vec<i64> {
    struct Seen {
        db: *mut rusqlite::ffi::sqlite3,
        last: i64,
        rows: Vec<i64>,
    }
    unsafe extern "C" fn committed(data: *mut std::ffi::c_void) -> std::ffi::c_int {
        // SAFETY: `data` is the `Seen` registered below, which outlives the hook.
        unsafe {
            let seen = &mut *data.cast::<Seen>();
            let total = i64::from(rusqlite::ffi::sqlite3_total_changes(seen.db));
            seen.rows.push(total - seen.last);
            seen.last = total;
        }
        0
    }
    // SAFETY: the hook is removed again before `seen` goes.
    unsafe {
        let db = conn.handle();
        let mut seen = Seen {
            db,
            last: i64::from(rusqlite::ffi::sqlite3_total_changes(db)),
            rows: Vec::new(),
        };
        rusqlite::ffi::sqlite3_commit_hook(db, Some(committed), std::ptr::from_mut(&mut seen).cast());
        work();
        rusqlite::ffi::sqlite3_commit_hook(db, None, std::ptr::null_mut());
        seen.rows
    }
}

#[test]
fn a_hub_note_is_renamed_moved_deleted_and_made_again_in_bounded_steps() {
    let hub = Hub::new(20_000);
    let changes: [(&str, &dyn Fn(&Hub)); 4] = [
        ("rename", &|hub| hub.rename("a/Hub.md", "a/Centre.md")),
        ("move", &|hub| hub.rename("a/Centre.md", "b/c/Centre.md")),
        ("delete", &|hub| hub.delete("b/c/Centre.md")),
        ("recreate", &|hub| hub.create("a/Hub.md", "again")),
    ];
    for (what, change) in changes {
        change(&hub);
        let (rows, longest) = hub.settle();
        println!("{what}: at most {rows} rows in a transaction, longest step {longest:?}");
        assert!(rows <= ROWS_PER_COMMIT, "{what}: {rows} rows in one transaction");
        assert!(!jobs_pending(&hub.conn, &hub.vault));
        hub.equals_a_full_build(what);
    }
}

#[test]
fn moving_a_note_with_a_title_of_its_own_resolves_only_links_written_with_folders() {
    let hub = Hub::new(3_000);
    hub.rename("a/Hub.md", "b/Hub.md");
    let kinds = || -> Vec<i64> {
        hub.conn
            .prepare("SELECT kind FROM resolved_edge_jobs ORDER BY kind")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let mut build = None;
    hub.step(&mut build);
    assert!(!kinds().contains(&JOB_KEY), "{:?}", kinds());
    assert!(kinds().contains(&JOB_PATH_LINKS));
    hub.settle();
    hub.equals_a_full_build("move");
}

/// Makes `count` linkers link to `a/Other.md` instead of the hub.
fn relink(hub: &Hub, count: usize) {
    hub.conn.execute_batch("BEGIN").unwrap();
    for i in 1..=count {
        let id = format!("k{i}");
        for sql in [
            "UPDATE knowledge_edges SET target_ref='Other' WHERE source=?1",
            "UPDATE knowledge_edge_targets SET target_ref='Other', target_key='other' WHERE source=?1",
            "UPDATE knowledge_notes SET revision=revision+1, updated_at=unixepoch() WHERE id=?1",
        ] {
            hub.conn.execute(sql, [&id]).unwrap();
        }
    }
    knowledge::bump_vault_revision(&hub.conn, &hub.vault).unwrap();
    hub.conn.execute_batch("COMMIT").unwrap();
}

#[test]
fn a_job_transaction_does_not_read_all_of_a_hubs_links() {
    let cost = |linkers: usize| {
        let hub = Hub::new(linkers);
        relink(&hub, 3);
        let mut build = None;
        assert!(!hub.step(&mut build), "the replay");
        // The step that resolves the three notes and writes what changed.
        crate::relocation::cost_tests::steps(&hub.conn, || {
            assert!(!jobs_step(&hub.conn, &hub.vault, &hub.root, None)
                .map(|_| false)
                .unwrap());
        })
    };
    let (small, large) = (cost(2_000), cost(20_000));
    println!("VM steps: {small} with 2,000 links, {large} with 20,000");
    assert!(large < small * 2, "{small} -> {large}");
}

#[test]
fn a_reader_resolves_no_links_under_the_write_lock() {
    let hub = Hub::new(300);
    let other = hub.path("a/Other.md");
    let targets = |hub: &Hub| -> Vec<String> {
        query_strings(&hub.conn, TARGETS_OF_SOURCE_SQL, &[&other]).unwrap()
    };
    let save = |content: &str| {
        std::fs::create_dir_all(Path::new(&other).parent().unwrap()).unwrap();
        knowledge::sync(&hub.conn, &hub.vault, &other, content).unwrap();
    };
    LOCKED_LOOKUPS.with(|count| count.set(0));
    save("[[nowhere]]");
    assert!(resolved_edges_current(&hub.conn, &hub.vault));
    assert_eq!(targets(&hub), ["nowhere"]);
    assert_eq!(LOCKED_LOOKUPS.with(|count| count.get()), 0);

    // With more work waiting than the reader does, its saved note still shows.
    hub.rename("a/Hub.md", "a/Centre.md");
    let mut build = None;
    assert!(!hub.step(&mut build));
    assert!(jobs_pending(&hub.conn, &hub.vault));
    save("[[elsewhere]]");
    assert!(resolved_edges_current(&hub.conn, &hub.vault));
    assert_eq!(targets(&hub), ["elsewhere"]);
    assert_eq!(LOCKED_LOOKUPS.with(|count| count.get()), 0);
    hub.settle();
    hub.equals_a_full_build("reader");
}

fn degree_of(hub: &Hub, node: &str) -> i64 {
    hub.conn
        .query_row(
            "SELECT degree FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2",
            params![hub.vault, node],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
        .unwrap_or(0)
}

#[test]
fn degrees_counted_by_a_job_stay_exact() {
    // Past the number of links that is counted on the spot.
    let hub = Hub::new(150);
    let links: String = (0..80).map(|i| format!("[[{i:05}]] ")).collect();
    let changes: [(&str, &dyn Fn()); 6] = [
        ("links in both directions", &|| {
            std::fs::create_dir_all(hub.root.join("a")).unwrap();
            knowledge::sync(&hub.conn, &hub.vault, &hub.path("a/Hub.md"), &links).unwrap();
        }),
        ("linked twice", &|| hub.create("c/Twice.md", "[[Hub]] and [[a/Hub]]")),
        ("deleted", &|| hub.delete("c/Twice.md")),
        ("made again", &|| hub.create("c/Twice.md", "[[Hub]]")),
        ("missing degree row", &|| {
            hub.conn
                .execute("DELETE FROM graph_node_degree WHERE note_id=?1", [hub.path("a/Hub.md")])
                .unwrap();
            hub.create("c/Third.md", "[[Hub]]");
        }),
        ("hub renamed", &|| hub.rename("a/Hub.md", "a/Centre.md")),
    ];
    for (what, change) in changes {
        change();
        hub.settle();
        assert!(!jobs_pending(&hub.conn, &hub.vault), "{what}");
        hub.equals_a_full_build(what);
    }
}

#[test]
fn a_degree_counted_before_its_links_went_is_not_written() {
    let hub = Hub::new(100);
    let node = hub.path("a/Hub.md");
    let range = vault_path_range(&hub.root);
    refresh_degree(&hub.conn, &hub.vault, &range, &node).unwrap();
    let work = resolve_jobs(&hub.conn, &hub.vault, &hub.root, None, JOB_SOURCES).unwrap();
    assert_eq!(work.degrees.len(), 1);
    // Most of its links go while the count waits for the write lock.
    hub.conn
        .execute(
            "DELETE FROM resolved_graph_edges WHERE target=?1 AND source IN
             (SELECT source FROM resolved_graph_edges WHERE target=?1 LIMIT 60)",
            [&node],
        )
        .unwrap();
    refresh_degree(&hub.conn, &hub.vault, &range, &node).unwrap();
    let exact = node_degree(&hub.conn, &range, &node).unwrap();
    apply_jobs(&hub.conn, &hub.vault, &hub.root, &work, Duration::MAX).unwrap();
    assert_eq!(degree_of(&hub, &node), exact);
}

#[test]
fn a_step_out_of_time_still_writes_a_note_and_goes_on_behind_it() {
    let hub = Hub::new(120);
    hub.rename("a/Hub.md", "a/Centre.md");
    let mut build = None;
    assert!(!hub.step(&mut build), "the replay");
    let linking = || -> i64 {
        hub.conn
            .query_row(
                "SELECT count(*) FROM resolved_graph_edges WHERE target=?1",
                [hub.path("a/Hub.md")],
                |r| r.get(0),
            )
            .unwrap()
    };
    let mut left = linking();
    let mut steps = 0;
    while link_jobs_pending(&hub.conn, &hub.vault) {
        let work = resolve_jobs(&hub.conn, &hub.vault, &hub.root, None, JOB_SOURCES).unwrap();
        apply_jobs(&hub.conn, &hub.vault, &hub.root, &work, Duration::ZERO).unwrap();
        let now = linking();
        assert!(left - now <= 1, "more than one note in a step");
        left = now;
        steps += 1;
        assert!(steps < 500, "no progress, {left} left");
    }
    assert_eq!(left, 0);
    hub.settle();
    hub.equals_a_full_build("one note a step");
}

#[test]
fn what_a_step_resolved_is_all_written_in_short_transactions() {
    let hub = Hub::new(120);
    relink(&hub, 5);
    let mut build = None;
    assert!(!hub.step(&mut build), "the replay");
    let rows = rows_per_commit(&hub.conn, || {
        jobs_step_within(&hub.conn, &hub.vault, &hub.root, None, Duration::ZERO).unwrap();
    });
    // Nothing is left to resolve a second time, and each note had its own.
    assert!(!link_jobs_pending(&hub.conn, &hub.vault));
    assert!(rows.len() >= 5, "{rows:?}");
    hub.settle();
    hub.equals_a_full_build("short transactions");
}

#[test]
fn opening_a_vault_takes_up_its_edges_only_after_a_first_index() {
    let hub = Hub::new(3);
    let due = || due_after_open(&hub.conn, &hub.vault);
    assert!(due(), "an indexed vault");
    crate::vault_tree::set_first_index_state(&hub.conn, &hub.vault, "running").unwrap();
    assert!(!due(), "a first index under way or cut short");
    crate::vault_tree::set_first_index_state(&hub.conn, &hub.vault, "done").unwrap();
    assert!(due());
    // A vault just added has nothing yet: its first index is about to start.
    hub.conn
        .execute("UPDATE knowledge_notes SET deleted=1 WHERE vault_id=?1", [&hub.vault])
        .unwrap();
    assert!(!due(), "no notes");
}

/// Run alone: `cargo test --lib hub_tests::longest -- --ignored --nocapture`.
#[test]
#[ignore = "timing"]
fn longest_transaction_with_a_much_linked_note_and_many_changed_notes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let hub = Hub::new(20_000);
    hub.conn.execute_batch("BEGIN").unwrap();
    for i in 1..=2_000 {
        let (id, block) = (format!("k{i}"), format!("b{i}"));
        for (sql, values) in [
            (
                "INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES(?1,?2,'Other',1)",
                vec![&id, &block],
            ),
            (
                "INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key)
                 VALUES(?2,'Other',?1,'other')",
                vec![&id, &block],
            ),
            (
                "UPDATE knowledge_notes SET revision=revision+1, updated_at=unixepoch() WHERE id=?1",
                vec![&id],
            ),
        ] {
            hub.conn.execute(sql, rusqlite::params_from_iter(values)).unwrap();
        }
    }
    knowledge::bump_vault_revision(&hub.conn, &hub.vault).unwrap();
    hub.conn.execute_batch("COMMIT").unwrap();

    let path = hub._dir.path().join("prism.db");
    let done = AtomicBool::new(false);
    // How long a write waits: one as a save takes the lock, one without it.
    let writer = |with_lock: bool| {
        let conn = db::Database::open(path.clone()).unwrap().conn;
        let mut longest = Duration::ZERO;
        while !done.load(Ordering::SeqCst) {
            let started = Instant::now();
            {
                let _lock = with_lock.then(|| knowledge::operations::lock().unwrap());
                conn.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
            }
            longest = longest.max(started.elapsed());
            std::thread::sleep(Duration::from_millis(37));
        }
        longest
    };
    std::thread::scope(|scope| {
        let save = scope.spawn(|| writer(true));
        let other = scope.spawn(|| writer(false));
        LONGEST_HOLD.with(|hold| hold.set(Duration::ZERO));
        let started = Instant::now();
        maintain_resolved_edges(&hub.conn, &hub.vault, &hub.root, None, 500, STEP_PAUSE, || Ok(true))
            .unwrap();
        done.store(true, Ordering::SeqCst);
        println!(
            "2,000 changed notes, 20,000 links: {:?} in all, longest transaction {:?}, \
             longest wait of a save {:?}, of a write outside the lock {:?}",
            started.elapsed(),
            LONGEST_HOLD.with(|hold| hold.get()),
            save.join().unwrap(),
            other.join().unwrap(),
        );
    });
    assert!(!jobs_pending(&hub.conn, &hub.vault));
    hub.equals_a_full_build("timing");
}

#[test]
fn work_left_half_done_is_taken_up_by_the_next_run() {
    let hub = Hub::new(2_000);
    hub.rename("a/Hub.md", "a/Centre.md");
    {
        let mut build = None;
        for _ in 0..4 {
            assert!(!hub.step(&mut build));
        }
    }
    assert!(jobs_pending(&hub.conn, &hub.vault));
    // Readers still get the links while the work goes on.
    assert!(resolved_edges_current(&hub.conn, &hub.vault));
    hub.settle();
    hub.equals_a_full_build("resumed");
}

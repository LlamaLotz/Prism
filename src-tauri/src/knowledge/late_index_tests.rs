use super::super::rename;
use super::*;
use std::time::Instant;

#[derive(Clone)]
struct TestHost {
    db: PathBuf,
    scope: Scope,
    told: Arc<Mutex<Vec<Indexed>>>,
}

impl Host for TestHost {
    fn open(&self) -> Result<Connection, String> {
        let conn = crate::db::Database::open(&self.db)?.conn;
        conn.busy_timeout(Duration::from_millis(50))
            .map_err(|e| e.to_string())?;
        Ok(conn)
    }

    fn scope(&self) -> Result<Scope, String> {
        Ok(self.scope.clone())
    }

    fn file(&self, _: &Scope, logical: &Path) -> PathBuf {
        logical.to_path_buf()
    }

    fn event(&self, _: &Connection, _: &Scope, kind: &str, id: &str) -> Result<(), String> {
        self.told.lock().unwrap().push(Indexed {
            id: id.to_string(),
            note_id: id.to_string(),
            title: kind.to_string(),
            updated_at: 0,
            changed: true,
            added_folders: None,
            aliases_changed: false,
        });
        Ok(())
    }

    fn announce(&self, _: &Connection, _: &Scope, done: &Indexed) -> Result<(), String> {
        self.told.lock().unwrap().push(done.clone());
        Ok(())
    }
}

fn fixture() -> (tempfile::TempDir, TestHost) {
    let dir = tempfile::tempdir().unwrap();
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    let root = PathBuf::from(crate::path_util::path_id(&canonical)).join("vault");
    std::fs::create_dir_all(&root).unwrap();
    let db = dir.path().join("prism.db");
    let conn = crate::db::Database::open(&db).unwrap().conn;
    let vault_id = super::super::vault(&conn, &root).unwrap();
    let scope = Scope {
        vault_id,
        root,
        generation: "test".into(),
    };
    let told = Arc::default();
    (dir, TestHost { db, scope, told })
}

/// What `write_file` does once it has validated the path.
fn save(host: &TestHost, id: &str, content: &str) -> Result<(), String> {
    let _mutation = super::super::operations::lock()?;
    std::fs::write(id, content).unwrap();
    saved(host, &host.scope, id, Path::new(id), content)
}

fn strings(conn: &Connection, sql: &str, id: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([id], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_save_on_a_busy_database_succeeds_and_is_indexed_later() {
    let (_dir, host) = fixture();
    let id = crate::path_util::path_id(&host.scope.root.join("Sub/New.md"));
    std::fs::create_dir_all(Path::new(&id).parent().unwrap()).unwrap();

    let other = crate::db::Database::open(&host.db).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    save(&host, &id, "---\ntags: [old]\n---\n[[First]]\n").unwrap();
    let newest = "---\ntags: [new]\n---\n[[Second]]\n";
    save(&host, &id, newest).unwrap();
    assert_eq!(std::fs::read_to_string(&id).unwrap(), newest);

    // The mutation lock is free while the later work waits for the database.
    std::thread::sleep(Duration::from_millis(200));
    let started = Instant::now();
    drop(super::super::operations::lock().unwrap());
    assert!(started.elapsed() < Duration::from_millis(1500));
    other.execute_batch("COMMIT").unwrap();

    wait_for("the later index work", || !host.told.lock().unwrap().is_empty());
    let conn = host.open().unwrap();
    assert_eq!(
        strings(&conn, "SELECT title FROM notes WHERE id=?1", &id),
        ["New"]
    );
    assert_eq!(
        strings(&conn, "SELECT tag_name FROM tags WHERE note_id=?1", &id),
        ["new"]
    );
    assert_eq!(
        strings(&conn, "SELECT target FROM links WHERE source=?1", &id),
        ["Second"]
    );
    assert_eq!(
        strings(&conn, "SELECT hash FROM knowledge_notes WHERE path=?1", &id),
        [super::super::blocks::hash(newest)]
    );
    // The sidebar hears of the new note, and of its folder, once.
    let told = host.told.lock().unwrap();
    assert_eq!(told.len(), 1);
    assert!(told[0].added_folders.is_some());
}

#[test]
fn a_save_that_fails_for_another_reason_still_fails() {
    let (dir, host) = fixture();
    let outside = crate::path_util::path_id(&dir.path().join("outside.md"));
    let error = save(&host, &outside, "text").unwrap_err();
    assert!(error.contains("outside"), "{error}");
    assert!(host.told.lock().unwrap().is_empty());
}

/// Takes the write lock on `other` when `conn` starts its first statement that
/// records a published operation.
unsafe extern "C" fn lock_after_publish(
    _: std::os::raw::c_uint,
    other: *mut std::os::raw::c_void,
    _: *mut std::os::raw::c_void,
    sql: *mut std::os::raw::c_void,
) -> std::os::raw::c_int {
    let sql = unsafe { std::ffi::CStr::from_ptr(sql.cast()) };
    let other = unsafe { &*other.cast::<Connection>() };
    if sql.to_bytes().starts_with(b"UPDATE knowledge_operations SET payload") && other.is_autocommit()
    {
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
    }
    0
}

#[test]
fn a_streamed_save_on_a_busy_database_is_finished_later() {
    use super::super::operations;
    let (_dir, host) = fixture();
    let scope = &host.scope;
    let conn = host.open().unwrap();
    let file = scope.root.join("Big.md");
    let id = crate::path_util::path_id(&file);
    std::fs::write(&file, "before").unwrap();
    super::super::sync(&conn, &scope.vault_id, &id, "before").unwrap();
    let staged = scope.root.join(".prism/recovery/uploads/staged");
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    let text = "---\ntags: [streamed]\n---\nafter\n";
    std::fs::write(&staged, text).unwrap();
    let revision = super::super::note_io::revision(&file).unwrap();
    let mutation =
        operations::capture_file(&conn, scope, "edit_note", &id, None, &staged, &revision).unwrap();

    let other = Box::new(host.open().unwrap());
    unsafe {
        rusqlite::ffi::sqlite3_trace_v2(
            conn.handle(),
            rusqlite::ffi::SQLITE_TRACE_STMT as _,
            Some(lock_after_publish),
            std::ptr::addr_of!(*other).cast_mut().cast(),
        );
    }
    let error = operations::apply_named(&conn, scope, &mutation, "op-1").unwrap_err();
    assert!(error.starts_with(operations::UNINDEXED), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    drop(conn);

    operation_later(&host, &scope.root, "op-1", "note_changed", &id);
    other.execute_batch("COMMIT").unwrap();
    wait_for("the later index work", || !host.told.lock().unwrap().is_empty());
    let conn = host.open().unwrap();
    assert_eq!(
        strings(&conn, "SELECT state FROM knowledge_operations WHERE id=?1", "op-1"),
        ["applied"]
    );
    assert_eq!(
        strings(&conn, "SELECT tag_name FROM tags WHERE note_id=?1", &id),
        ["streamed"]
    );
}

/// Takes the write lock on a second connection when `conn` starts its first
/// statement beginning with `prefix`.
pub(crate) struct LockAt {
    pub(crate) other: Connection,
    prefix: &'static str,
}

unsafe extern "C" fn lock_at(
    _: std::os::raw::c_uint,
    context: *mut std::os::raw::c_void,
    _: *mut std::os::raw::c_void,
    sql: *mut std::os::raw::c_void,
) -> std::os::raw::c_int {
    let sql = unsafe { std::ffi::CStr::from_ptr(sql.cast()) };
    let lock = unsafe { &*context.cast::<LockAt>() };
    if sql.to_bytes().starts_with(lock.prefix.as_bytes()) && lock.other.is_autocommit() {
        lock.other.execute_batch("BEGIN IMMEDIATE").unwrap();
    }
    0
}

pub(crate) fn lock_when(other: Connection, conn: &Connection, prefix: &'static str) -> Box<LockAt> {
    let lock = Box::new(LockAt { other, prefix });
    unsafe {
        rusqlite::ffi::sqlite3_trace_v2(
            conn.handle(),
            rusqlite::ffi::SQLITE_TRACE_STMT as _,
            Some(lock_at),
            std::ptr::addr_of!(*lock).cast_mut().cast(),
        );
    }
    lock
}

fn tagged_note(host: &TestHost, conn: &Connection, name: &str) -> String {
    let id = crate::path_util::path_id(&host.scope.root.join(name));
    let text = "---\ntags: [physics]\n---\nBody @physics\n";
    std::fs::write(&id, text).unwrap();
    super::super::sync(conn, &host.scope.vault_id, &id, text).unwrap();
    crate::db::upsert_note(conn, &id, name.trim_end_matches(".md"), &id, &[]).unwrap();
    crate::db::sync_note_tags(conn, &id, text).unwrap();
    id
}

#[test]
fn a_topic_rename_on_a_busy_database_is_indexed_later() {
    let (_dir, host) = fixture();
    let scope = &host.scope;
    let conn = host.open().unwrap();
    let ids = [tagged_note(&host, &conn, "a.md"), tagged_note(&host, &conn, "b.md")];
    let lock = lock_when(host.open().unwrap(), &conn, "BEGIN IMMEDIATE");

    crate::db::rename_topic_tag_in_vault(&conn, &scope.vault_id, &scope.root, "physics", "optics")
        .unwrap();
    for id in &ids {
        assert!(std::fs::read_to_string(id).unwrap().contains("optics"));
    }
    drop(conn);
    lock.other.execute_batch("COMMIT").unwrap();

    crate::db::finish_topic_renames(&|| host.open(), &scope.vault_id, &scope.root, &|| true)
        .1
        .unwrap();
    let conn = host.open().unwrap();
    for id in &ids {
        assert_eq!(
            strings(&conn, "SELECT tag_name FROM tags WHERE note_id=?1", id),
            ["optics"]
        );
    }
    assert_eq!(
        strings(
            &conn,
            "SELECT state FROM topic_rename_journal WHERE vault_id=?1",
            &scope.vault_id
        ),
        ["done"]
    );
}

#[test]
fn a_topic_rename_busy_before_any_file_changed_is_an_error() {
    let (_dir, host) = fixture();
    let scope = &host.scope;
    let conn = host.open().unwrap();
    let id = tagged_note(&host, &conn, "a.md");
    let before = std::fs::read_to_string(&id).unwrap();
    let other = host.open().unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let error = crate::db::rename_topic_tag_in_vault(
        &conn,
        &scope.vault_id,
        &scope.root,
        "physics",
        "optics",
    )
    .unwrap_err();
    assert!(crate::db::is_busy(&error), "{error}");
    assert_eq!(std::fs::read_to_string(&id).unwrap(), before);
}

#[test]
fn a_save_during_an_index_build_does_not_wait_for_the_build() {
    let (_dir, host) = fixture();
    let id = crate::path_util::path_id(&host.scope.root.join("n.md"));
    let other = host.open().unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let build = crate::db::IndexBuildGuard::new();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        other.execute_batch("COMMIT").unwrap();
    });
    let started = Instant::now();
    save(&host, &id, "text").unwrap();
    let waited = started.elapsed();
    drop(build);
    release.join().unwrap();
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    wait_for("the later index work", || !host.told.lock().unwrap().is_empty());
}

/// A tagged, indexed note with one embedding row, about to be renamed.
fn renamed_fixture() -> (tempfile::TempDir, TestHost, Connection, String, String) {
    let (dir, host) = fixture();
    let conn = host.open().unwrap();
    let old = tagged_note(&host, &conn, "Old.md");
    conn.execute(
        "INSERT INTO embeddings(note_id,vector) VALUES (?1,x'00000000')",
        [&old],
    )
    .unwrap();
    let new = crate::path_util::path_id(&host.scope.root.join("New.md"));
    std::fs::rename(&old, &new).unwrap();
    (dir, host, conn, old, new)
}

fn rename_rows(
    host: &TestHost,
    conn: &Connection,
    old: &str,
    new: &str,
) -> Result<Option<()>, String> {
    let moved = rename::move_note_rows(conn, &host.scope, old, new, Path::new(new)).map(|_| ());
    rename::or_put_back(moved, Path::new(old), Path::new(new))
}

fn rows_of(conn: &Connection, id: &str) -> [usize; 3] {
    [
        strings(conn, "SELECT path FROM knowledge_notes WHERE path=?1", id).len(),
        strings(conn, "SELECT title FROM notes WHERE id=?1", id).len(),
        strings(conn, "SELECT note_id FROM embeddings WHERE note_id=?1", id).len(),
    ]
}

#[test]
fn a_renamed_note_takes_its_rows_and_embeddings_along() {
    let (_dir, host, conn, old, new) = renamed_fixture();
    assert_eq!(rename_rows(&host, &conn, &old, &new), Ok(Some(())));
    assert_eq!(rows_of(&conn, &old), [0, 0, 0]);
    assert_eq!(rows_of(&conn, &new), [1, 1, 1]);
}

#[test]
fn a_rename_on_a_busy_database_puts_the_file_back() {
    let (_dir, host, conn, old, new) = renamed_fixture();
    let other = host.open().unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = rename_rows(&host, &conn, &old, &new).unwrap_err();
    assert!(crate::db::is_busy(&error), "{error}");
    assert!(Path::new(&old).is_file() && !Path::new(&new).exists());
    assert_eq!(rows_of(&conn, &old), [1, 1, 1]);
}

#[test]
fn a_rename_that_fails_at_a_later_step_moves_no_row() {
    let (_dir, host, conn, old, new) = renamed_fixture();
    conn.execute_batch(
        "CREATE TRIGGER fail_row BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT,'injected'); END",
    )
    .unwrap();
    let error = rename_rows(&host, &conn, &old, &new).unwrap_err();
    assert!(error.contains("injected"), "{error}");
    assert!(Path::new(&old).is_file() && !Path::new(&new).exists());
    assert_eq!(rows_of(&conn, &old), [1, 1, 1]);
    assert_eq!(rows_of(&conn, &new), [0, 0, 0]);
}

#[test]
fn renaming_back_never_replaces_a_file_and_handles_letter_case() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("a.md"), dir.path().join("b.md"));
    std::fs::write(&new, "renamed").unwrap();
    std::fs::write(&old, "arrived meanwhile").unwrap();
    assert!(!rename::put_back(&new, &old));
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "arrived meanwhile");
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "renamed");

    let (old, new) = (dir.path().join("note.md"), dir.path().join("Note.md"));
    std::fs::write(&new, "case").unwrap();
    assert!(rename::put_back(&new, &old));
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&"note.md".to_string()), "{names:?}");
    assert!(!names.contains(&"Note.md".to_string()), "{names:?}");
}

#[test]
fn a_folder_move_that_fails_part_way_changes_no_row() {
    let (_dir, host) = fixture();
    let conn = host.open().unwrap();
    let root = &host.scope.root;
    let root_key = crate::vault_tree::vault_root_key(root);
    std::fs::create_dir_all(root.join("Old")).unwrap();
    let note = tagged_note(&host, &conn, "Old/n.md");
    crate::vault_tree::ensure_folder_chain(&conn, &root_key, "Old").unwrap();
    conn.execute("UPDATE notes SET parent_rel='Old' WHERE id=?1", [&note])
        .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_move BEFORE UPDATE OF path ON knowledge_notes
         BEGIN SELECT RAISE(ABORT,'injected'); END",
    )
    .unwrap();
    let folder = rename::FolderMove {
        old_prefix: crate::path_util::path_id(&root.join("Old")),
        new_prefix: crate::path_util::path_id(&root.join("New")),
        old_rel: "Old".into(),
        new_rel: "New".into(),
    };
    rename::move_folder_rows(&conn, root, &folder).unwrap_err();
    assert_eq!(
        strings(&conn, "SELECT parent_rel FROM notes WHERE id=?1", &note),
        ["Old"]
    );
}

/// Runs `work` on a connection of its own while another program holds the
/// database, and returns how long a command then waits for the mutation lock.
fn lock_wait_beside(
    host: &TestHost,
    work: impl FnOnce(Connection) + Send + 'static,
) -> Duration {
    let other = host.open().unwrap();
    let conn = host.open().unwrap();
    conn.busy_timeout(Duration::from_secs(4)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let background = std::thread::spawn(move || work(conn));
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    drop(super::super::operations::lock().unwrap());
    let waited = started.elapsed();
    other.execute_batch("COMMIT").unwrap();
    background.join().unwrap();
    waited
}

#[test]
fn background_work_waits_for_a_busy_database_without_the_mutation_lock() {
    let (_dir, host) = fixture();
    let conn = host.open().unwrap();
    let id = tagged_note(&host, &conn, "a.md");
    let vault = host.scope.vault_id.clone();
    drop(conn);
    let mut held = Vec::new();
    let mut check = |name: &str, waited: Duration| {
        if waited > Duration::from_millis(1500) {
            held.push(format!("{name}: {waited:?}"));
        }
    };
    check(
        "watcher batch",
        lock_wait_beside(&host, |conn| {
            let _ = crate::watcher::begin_batch(&conn, &|| false);
        }),
    );
    let (scope, path) = (host.scope.clone(), PathBuf::from(&id));
    check(
        "watcher comparison after a mask",
        lock_wait_beside(&host, move |conn| {
            let _saves = super::super::operations::lock_writable(&conn);
            if _saves.is_ok() {
                crate::watcher::record_same_content(&conn, &scope, &path);
            }
        }),
    );
    let owner = vault.clone();
    check(
        "purge drain",
        lock_wait_beside(&host, move |conn| {
            let _ = crate::purge::drain_step(&conn, &owner);
        }),
    );
    check(
        "edge maintenance",
        lock_wait_beside(&host, |conn| {
            let _ = crate::resolver::maintenance_tx(&conn, |_| Ok(()));
        }),
    );
    assert!(held.is_empty(), "lock held while waiting: {held:?}");
}

#[test]
fn saves_stay_quick_beside_a_watcher_event_and_a_job_on_a_busy_database() {
    let (_dir, host) = fixture();
    let conn = host.open().unwrap();
    conn.execute(
        "INSERT INTO purge_queue(vault_id,path,folder) VALUES (?1,?2,0)",
        params![host.scope.vault_id, "gone.md"],
    )
    .unwrap();
    let other = host.open().unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let watcher = host.clone();
    let watcher = std::thread::spawn(move || {
        let conn = watcher.open().unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        let (_lock, tx) = crate::watcher::begin_batch(&conn, &|| true).unwrap();
        tx.commit().unwrap();
    });
    let job = host.clone();
    let job = std::thread::spawn(move || {
        let conn = job.open().unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        crate::db::retry_busy(&|| true, || {
            crate::purge::drain_step(&conn, &job.scope.vault_id)
        })
        .unwrap();
    });
    std::thread::sleep(Duration::from_millis(200));
    for name in ["one.md", "two.md"] {
        let id = crate::path_util::path_id(&host.scope.root.join(name));
        let started = Instant::now();
        save(&host, &id, "text").unwrap();
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(2), "{name}: {waited:?}");
    }
    std::thread::sleep(Duration::from_secs(1));
    other.execute_batch("COMMIT").unwrap();
    watcher.join().unwrap();
    job.join().unwrap();
    assert!(strings(&conn, "SELECT path FROM purge_queue WHERE vault_id=?1", &host.scope.vault_id).is_empty());
    wait_for("both saves to be indexed", || {
        host.told.lock().unwrap().len() >= 2
    });
}

#[test]
fn a_topic_rename_stopped_between_chunks_by_a_busy_database_goes_on_later() {
    let (_dir, host) = fixture();
    let scope = &host.scope;
    let conn = host.open().unwrap();
    let ids: Vec<String> = (0..15)
        .map(|n| tagged_note(&host, &conn, &format!("{n:02}.md")))
        .collect();
    // Held from the moment the second chunk asks for the mutation lock.
    let calls = std::cell::Cell::new(0);
    let lock = std::cell::RefCell::new(None);
    let keep_going = || {
        calls.set(calls.get() + 1);
        if calls.get() == 2 {
            *lock.borrow_mut() = Some(lock_when(
                host.open().unwrap(),
                &conn,
                "PRAGMA busy_timeout",
            ));
        }
        true
    };
    let later = std::cell::Cell::new(0);
    let (mut updated, mut failures) = (Vec::new(), Vec::new());
    let result = crate::db::rename_topic_tag_core(
        &conn,
        &scope.vault_id,
        &scope.root,
        "physics",
        "optics",
        true,
        &keep_going,
        &mut updated,
        &mut failures,
        &|| later.set(later.get() + 1),
    );
    assert_eq!((result, later.get(), updated.len()), (Ok(()), 1, 10));

    unsafe { rusqlite::ffi::sqlite3_trace_v2(conn.handle(), 0, None, std::ptr::null_mut()) };
    lock.take().unwrap().other.execute_batch("COMMIT").unwrap();
    drop(conn);
    crate::db::finish_topic_renames(&|| host.open(), &scope.vault_id, &scope.root, &|| true)
        .1
        .unwrap();
    let conn = host.open().unwrap();
    for id in &ids {
        assert_eq!(
            strings(&conn, "SELECT tag_name FROM tags WHERE note_id=?1", id),
            ["optics"]
        );
    }
}


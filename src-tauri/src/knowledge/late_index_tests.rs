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
    assert!(started.elapsed() < Duration::from_millis(500));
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

    operation_later(&host, &scope.root, "op-1", &id);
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
struct LockAt {
    other: Connection,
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

fn lock_when(host: &TestHost, conn: &Connection, prefix: &'static str) -> Box<LockAt> {
    let lock = Box::new(LockAt {
        other: host.open().unwrap(),
        prefix,
    });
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
    let lock = lock_when(&host, &conn, "BEGIN IMMEDIATE");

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

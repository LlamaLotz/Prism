use std::time::Instant;

use super::*;
use crate::relocation::cost_tests::{steps, Vault};

fn count(conn: &Connection, sql: &str, args: &[&str]) -> i64 {
    conn.query_row(sql, rusqlite::params_from_iter(args), |r| r.get(0))
        .unwrap()
}

/// Rows of the tables that show a note, under `folder`.
fn visible(v: &Vault, folder: &str) -> Vec<(&'static str, i64)> {
    let low = format!("{}{}", v.path(folder), std::path::MAIN_SEPARATOR);
    let high = vault_tree::prefix_upper_bound(&low);
    [
        ("notes", "id", ""),
        ("knowledge_notes", "path", " AND deleted=0"),
        ("tags", "note_id", ""),
        ("aliases", "note_id", ""),
        ("links", "source", ""),
        ("backlinks", "source_path", ""),
        ("backlinks", "target_path", ""),
        ("resolved_graph_edges", "source", ""),
        ("resolved_graph_edges", "target", ""),
        ("denied_links", "note_path", ""),
        ("graph_node_degree", "note_id", ""),
    ]
    .into_iter()
    .map(|(table, column, more)| {
        let sql = format!("SELECT count(*) FROM {table} WHERE {column}>=?1 AND {column}<?2{more}");
        (table, count(&v.db.conn, &sql, &[&low, &high]))
    })
    .filter(|(_, rows)| *rows > 0)
    .collect()
}

fn delete_files(v: &Vault, folder: &str) {
    let _ = std::fs::remove_dir_all(v.root.join(folder));
}

fn hide_folder(v: &Vault, conn: &Connection, folder: &str) -> Hidden {
    let id = v.path(folder);
    request(conn, &v.scope.vault_id, &id).unwrap();
    let key = vault_tree::vault_root_key(&v.root);
    hide(conn, &v.scope.vault_id, &v.root, &id, Some((&key, folder)), &|path| {
        !Path::new(path).exists()
    })
    .unwrap()
}

fn finish_vault(v: &Vault) {
    finish(&v.db.conn, &v.scope.vault_id, &v.root, &|path| PathBuf::from(path)).unwrap();
}

/// Every row of every table, without the columns that record when.
fn dump(conn: &Connection) -> std::collections::BTreeMap<String, Vec<String>> {
    let tables: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'
               AND name NOT LIKE 'knowledge_fts_%'
               AND name NOT IN ('purge_queue','maintenance_state','knowledge_events')",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|table| {
            let columns: Vec<String> = conn
                .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .filter(|name: &String| !["updated_at", "revision", "created_at"].contains(&name.as_str()))
                .collect();
            let list = columns
                .iter()
                .map(|column| format!("quote(\"{column}\")"))
                .collect::<Vec<_>>()
                .join("||'|'||");
            let mut rows: Vec<String> = conn
                .prepare(&format!("SELECT {list} FROM \"{table}\""))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            rows.sort();
            (table, rows)
        })
        .collect()
}

#[test]
fn nothing_of_a_deleted_folder_is_shown_after_the_first_pass() {
    let v = Vault::new(20);
    assert!(!visible(&v, "zz").is_empty());
    let hidden = hide_folder(&v, &v.db.conn, "zz");
    assert_eq!(hidden.notes.len(), 20);
    assert_eq!(visible(&v, "zz"), []);
    let conn = &v.db.conn;
    assert_eq!(
        count(conn, "SELECT count(*) FROM purge_queue WHERE folder=1", &[]),
        0
    );
    assert_eq!(
        count(conn, "SELECT count(*) FROM purge_queue WHERE folder=0", &[]),
        20
    );
    let hidden = hide_folder(&v, conn, "F");
    assert_eq!(hidden.notes.len(), 0, "the files are still there");
    delete_files(&v, "F");
    let hidden = hide_folder(&v, conn, "F");
    assert_eq!(hidden.notes.len(), 5);
    assert_eq!(hidden.folders, ["F"]);
    assert_eq!(visible(&v, "F"), []);
    // The folder's own notes are not embedded again.
    let pending: Vec<String> = conn
        .prepare(&crate::engine::backfill::page_sql())
        .unwrap()
        .query_map(
            params![v.scope.vault_id, "m", i64::MAX, "", 1000],
            |r| r.get(1),
        )
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!pending.iter().any(|path| hidden.notes.contains(path)));
}

#[test]
fn the_same_rows_go_as_with_the_note_by_note_purge() {
    let v = Vault::new(60);
    delete_files(&v, "F");
    let conn = &v.db.conn;
    for i in 0..5 {
        let path = v.path(&format!("F/n{i}.md"));
        for sql in [
            "INSERT OR REPLACE INTO embeddings(note_id,vector) VALUES(?1,x'00')",
            "INSERT OR REPLACE INTO block_embeddings(note_id,block_id,text,vector) VALUES(?1,'b','x',x'00')",
            "INSERT OR REPLACE INTO block_vectors_i8(note_id,block_id,scale,vector) VALUES(?1,'b',1.0,x'00')",
            "INSERT OR REPLACE INTO tags(note_id,tag_name) VALUES(?1,'t')",
            "INSERT INTO aliases(note_id,alias) VALUES(?1,'a')",
            "INSERT OR REPLACE INTO denied_links(note_path,kind,target) VALUES(?1,'keyword','x')",
            "INSERT INTO backlinks(source_path,target_path) VALUES('elsewhere',?1)",
            "INSERT OR REPLACE INTO links(source,target) VALUES('elsewhere',?1)",
            "INSERT OR REPLACE INTO resolved_graph_edges(source,target) VALUES('elsewhere',?1)",
            "INSERT OR REPLACE INTO note_history_base(note_path,original_content) VALUES(?1,'x')",
        ] {
            conn.execute(sql, [&path]).unwrap();
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = |name: &str| {
        let path = dir.path().join(name);
        conn.execute("VACUUM INTO ?1", [path.to_string_lossy()]).unwrap();
        db::Database::open(&path).unwrap()
    };
    let (old, new) = (copy("old.db"), copy("new.db"));
    let root_key = vault_tree::vault_root_key(&v.root);
    for folder in ["F", "zz"] {
        let low = format!("{}{}", v.path(folder), std::path::MAIN_SEPARATOR);
        let ids: Vec<String> = old
            .conn
            .prepare("SELECT id FROM notes WHERE id>=?1 AND id<?2")
            .unwrap()
            .query_map(params![low, vault_tree::prefix_upper_bound(&low)], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(!ids.is_empty());
        for id in ids {
            crate::purge_deleted_note_rows(&old.conn, &id);
        }
        vault_tree::remove_folder_rows(&old.conn, &root_key, folder).unwrap();
        hide_folder(&v, &new.conn, folder);
    }
    drain(&new.conn, &v.scope.vault_id).unwrap();
    let (old, new) = (dump(&old.conn), dump(&new.conn));
    for (table, rows) in &old {
        let kept = &new[table];
        let extra: Vec<_> = kept.iter().filter(|r| !rows.contains(r)).take(3).collect();
        let lost: Vec<_> = rows.iter().filter(|r| !kept.contains(r)).take(3).collect();
        assert!(rows == kept, "{table}: kept {extra:?}, lost {lost:?}");
    }
}

#[test]
fn an_interrupted_delete_is_finished_later() {
    let v = Vault::new(PURGE_BATCH * 3);
    let conn = &v.db.conn;
    let heavy = "SELECT count(*) FROM block_embeddings WHERE block_id LIKE 'b%'";
    // Stopped before anything was hidden.
    request(conn, &v.scope.vault_id, &v.path("zz")).unwrap();
    finish_vault(&v);
    assert_eq!(visible(&v, "zz"), []);
    assert_eq!(count(conn, heavy, &[]), 0);
    assert_eq!(count(conn, "SELECT count(*) FROM purge_queue", &[]), 0);

    // Stopped between two batches of the second pass.
    let v = Vault::new(PURGE_BATCH * 3);
    let conn = &v.db.conn;
    hide_folder(&v, conn, "zz");
    assert!(drain_step(conn, &v.scope.vault_id).unwrap());
    assert_eq!(count(conn, heavy, &[]), PURGE_BATCH as i64 * 2);
    finish_vault(&v);
    assert_eq!(count(conn, heavy, &[]), 0);
    assert_eq!(count(conn, "SELECT count(*) FROM purge_queue", &[]), 0);
}

#[test]
fn a_note_made_again_at_the_same_path_keeps_its_rows() {
    let v = Vault::new(0);
    let conn = &v.db.conn;
    delete_files(&v, "F");
    hide_folder(&v, conn, "F");

    let path = v.path("F/n0.md");
    std::fs::create_dir_all(v.root.join("F")).unwrap();
    let text = "# n0\n\nquokka [[L]] @fresh";
    std::fs::write(&path, text).unwrap();
    crate::knowledge::sync(conn, &v.scope.vault_id, &path, text).unwrap();
    db::upsert_note_with_stat(conn, &path, "n0", &path, &["again".into()], None, None, Some("F"))
        .unwrap();
    db::sync_note_tags(conn, &path, text).unwrap();
    conn.execute(
        "INSERT INTO block_embeddings(note_id,block_id,text,vector) VALUES(?1,'new','x',x'00')",
        [&path],
    )
    .unwrap();
    drain(conn, &v.scope.vault_id).unwrap();

    for sql in [
        "SELECT count(*) FROM knowledge_notes WHERE path=?1 AND deleted=0",
        "SELECT count(*) FROM tags WHERE note_id=?1",
        "SELECT count(*) FROM aliases WHERE note_id=?1",
        "SELECT count(*) FROM block_embeddings WHERE note_id=?1",
    ] {
        assert_eq!(count(conn, sql, &[&path]), 1, "{sql}");
    }
    let found = "SELECT count(*) FROM knowledge_fts f
         JOIN knowledge_notes n ON n.id=f.note_id
         WHERE knowledge_fts MATCH 'quokka' AND n.path=?1";
    assert!(count(conn, found, &[&path]) > 0);
    let edges = "SELECT count(*) FROM knowledge_edges e
         JOIN knowledge_notes n ON n.id=e.source WHERE n.path=?1";
    assert!(count(conn, edges, &[&path]) > 0);
}

#[test]
fn a_save_gets_in_while_a_large_folder_is_being_removed() {
    let v = Vault::new(3_000);
    let vault_id = v.scope.vault_id.clone();
    let folder = v.path("zz");
    let db_path = v.db_path.clone();
    let root = v.root.clone();
    let worker = std::thread::spawn(move || {
        let conn = db::Database::open(&db_path).unwrap().conn;
        request(&conn, &vault_id, &folder).unwrap();
        hide(&conn, &vault_id, &root, &folder, None, &|path| !Path::new(path).exists()).unwrap();
        drain(&conn, &vault_id).unwrap();
    });
    let conn = &v.db.conn;
    let queued = || count(conn, "SELECT count(*) FROM purge_queue WHERE folder=0", &[]);
    while queued() == 0 {
        std::thread::yield_now();
    }
    let mut saves = 0;
    while !worker.is_finished() && saves < 3 {
        let _mutation = knowledge::operations::lock().unwrap();
        let path = v.path("T.md");
        crate::knowledge::sync(conn, &v.scope.vault_id, &path, &format!("# T {saves}")).unwrap();
        saves += 1;
    }
    let left = queued();
    worker.join().unwrap();
    assert_eq!(saves, 3);
    assert!(left > 0, "the saves waited for the whole removal");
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
fn a_transaction_holds_a_fixed_number_of_notes() {
    let largest = |notes: usize| {
        let v = Vault::new(notes);
        let conn = &v.db.conn;
        let commits = rows_per_commit(conn, || {
            hide_folder(&v, conn, "zz");
            drain(conn, &v.scope.vault_id).unwrap();
        });
        assert!(commits.len() > notes / HIDE_BATCH + notes / PURGE_BATCH);
        commits.into_iter().max().unwrap()
    };
    let (small, large) = (largest(400), largest(1_600));
    assert!(large <= small + small / 10, "{small} -> {large}");
}

#[test]
fn removing_a_folder_costs_the_same_in_a_larger_vault() {
    let cost = |filler: usize| {
        let v = Vault::new(filler);
        let conn = &v.db.conn;
        delete_files(&v, "F");
        (
            steps(conn, || {
                hide_folder(&v, conn, "F");
            }),
            steps(conn, || drain(conn, &v.scope.vault_id).unwrap()),
        )
    };
    let (small, large) = (cost(2_000), cost(20_000));
    println!("STEPS hide 5 notes: {} -> {}, drain: {} -> {}", small.0, large.0, small.1, large.1);
    assert!(large.0 < small.0 * 3 / 2 + 2_000, "hide {} -> {}", small.0, large.0);
    assert!(large.1 < small.1 * 3 / 2 + 2_000, "drain {} -> {}", small.1, large.1);
}

#[test]
fn nothing_is_written_into_a_folder_being_deleted() {
    let folder = Path::new("/vault/one/Area");
    let deleting = Deleting::new(folder);
    assert!(check_not_deleting(&folder.join("a.md")).is_err());
    assert!(check_not_deleting(folder).is_err());
    assert!(check_not_deleting(Path::new("/vault/one/Area 2/a.md")).is_ok());
    drop(deleting);
    assert!(check_not_deleting(&folder.join("a.md")).is_ok());
}

/// The rows a deleted folder would lose, and the request for it.
fn kept(v: &Vault) -> (i64, i64) {
    let conn = &v.db.conn;
    (
        count(conn, "SELECT count(*) FROM notes", &[]),
        count(conn, "SELECT count(*) FROM purge_queue WHERE folder=1", &[]),
    )
}

#[test]
fn nothing_is_removed_while_the_vault_is_not_there() {
    let v = Vault::new(20);
    request(&v.db.conn, &v.scope.vault_id, &v.path("zz")).unwrap();
    let before = kept(&v);
    let away = v.root.with_extension("away");
    std::fs::rename(&v.root, &away).unwrap();
    finish_vault(&v);
    assert_eq!(kept(&v), before);

    // Gone while the files are being looked for.
    std::fs::rename(&away, &v.root).unwrap();
    let done = finish(&v.db.conn, &v.scope.vault_id, &v.root, &|path| {
        let _ = std::fs::rename(&v.root, &away);
        PathBuf::from(path)
    });
    assert!(done.is_err());
    assert_eq!(kept(&v), before);
}

#[test]
fn a_finished_delete_says_what_it_took_out_of_view() {
    let v = Vault::new(0);
    request(&v.db.conn, &v.scope.vault_id, &v.path("F")).unwrap();
    delete_files(&v, "F");
    let hidden = finish(&v.db.conn, &v.scope.vault_id, &v.root, &|path| PathBuf::from(path))
        .unwrap();
    assert_eq!(hidden.notes.len(), 5);
    assert_eq!(hidden.folders, ["F"]);
}

#[test]
fn nothing_is_moved_into_a_folder_being_deleted() {
    let v = Vault::new(0);
    let _deleting = Deleting::new(&v.root.join("M"));
    let router = crate::relocation::PathRouter::default();
    for (kind, old, new) in [
        ("note", "D.md", "M/D.md"),
        ("folder", "F", "M/F"),
        ("note", "M/m.md", "m.md"),
    ] {
        let done = crate::relocation::register_relocation(
            &v.db.conn, &v.scope, &router, kind, old, new,
        );
        assert!(done.is_err(), "{old} -> {new}");
    }
    assert!(
        crate::knowledge::operations::validate(&v.root, &v.root.join("M").join("x.md")).is_err()
    );
    assert!(
        crate::knowledge::operations::atomic_write(&v.root.join("M").join("x.md"), b"x", true)
            .is_err()
    );
    assert!(!v.root.join("M").join("x.md").exists());
}

/// Topics and how many notes carry each, as the topics page gets them.
fn topic_counts(conn: &Connection, v: &Vault) -> Vec<(String, usize)> {
    crate::topics::get_topic_summaries_for(
        conn, &v.scope.vault_id, &v.root, None, None, None, None,
    )
    .unwrap()
    .items
    .into_iter()
    .map(|item| (item.tag, item.note_count))
    .collect()
}

/// The same from a copy of the database whose stored counts are thrown away.
fn counted_from_nothing(v: &Vault) -> Vec<(String, usize)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.db");
    v.db.conn.execute("VACUUM INTO ?1", [path.to_string_lossy()]).unwrap();
    let copy = db::Database::open(&path).unwrap();
    for table in ["topic_state", "topic_vaults", "topic_ids", "topic_counts",
                  "topic_members", "topic_dirty"] {
        copy.conn.execute_batch(&format!("DROP TABLE IF EXISTS {table}")).unwrap();
    }
    topic_counts(&copy.conn, v)
}

/// Drops the fixture's filler tag, which is written without marking anything.
fn without_filler(v: &Vault) {
    v.db.conn.execute("DELETE FROM tags WHERE tag_name='filler'", []).unwrap();
}

fn tag(v: &Vault, rel: &str, tags: &str) -> String {
    let path = v.path(rel);
    db::sync_note_tags(&v.db.conn, &path, &format!("---\ntags: [{tags}]\n---\n")).unwrap();
    path
}

#[test]
fn topic_counts_are_right_after_a_folder_delete() {
    let v = Vault::new(0);
    without_filler(&v);
    tag(&v, "F/n0.md", "kept, gone");
    tag(&v, "F/n1.md", "gone");
    tag(&v, "D.md", "kept");
    assert_eq!(topic_counts(&v.db.conn, &v), [("gone".into(), 2), ("kept".into(), 2)]);
    delete_files(&v, "F");
    hide_folder(&v, &v.db.conn, "F");
    assert_eq!(topic_counts(&v.db.conn, &v), [("kept".to_string(), 1)]);
    drain(&v.db.conn, &v.scope.vault_id).unwrap();
    assert_eq!(topic_counts(&v.db.conn, &v), counted_from_nothing(&v));
}

#[test]
fn topic_counts_are_right_after_a_note_is_renamed_or_removed() {
    let v = Vault::new(0);
    let conn = &v.db.conn;
    without_filler(&v);
    let old = tag(&v, "D.md", "moved");
    let gone = tag(&v, "T.md", "gone");
    topic_counts(conn, &v);
    let new = v.path("Renamed.md");
    std::fs::rename(&old, &new).unwrap();
    let text = "---\ntags: [moved]\n---\n";
    std::fs::write(&new, text).unwrap();
    knowledge::move_path(conn, &old, &new).unwrap();
    db::upsert_note_with_stat(conn, &new, "Renamed", &new, &[], None, None, Some("")).unwrap();
    db::sync_note_tags(conn, &new, text).unwrap();
    // A reader counts here, while the old row is still there.
    topic_counts(conn, &v);
    crate::drop_moved_note_row(conn, &old, &new);
    assert_eq!(topic_counts(conn, &v), counted_from_nothing(&v));

    std::fs::remove_file(&gone).unwrap();
    crate::purge_deleted_note_rows(conn, &gone);
    assert_eq!(topic_counts(conn, &v), [("moved".to_string(), 1)]);
    assert_eq!(topic_counts(conn, &v), counted_from_nothing(&v));
}

#[test]
fn a_hide_batch_ends_when_its_time_is_up() {
    let v = Vault::new(200);
    let conn = &v.db.conn;
    let id = v.path("zz");
    request(conn, &v.scope.vault_id, &id).unwrap();
    // A cold disk: looking for each file takes a while.
    let slow = |_: &str| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        true
    };
    let commits = rows_per_commit(conn, || {
        hide(conn, &v.scope.vault_id, &v.root, &id, None, &slow).unwrap();
    });
    assert!(commits.len() >= 200 / HIDE_STEP, "{commits:?}");
    assert_eq!(visible(&v, "zz"), []);
}

#[test]
fn a_drain_batch_ends_when_its_time_is_up() {
    let v = Vault::new(PURGE_BATCH);
    let conn = &v.db.conn;
    hide_folder(&v, conn, "zz");
    let queued = || count(conn, "SELECT count(*) FROM purge_queue WHERE folder=0", &[]);
    unsafe extern "C" fn slow(_: *mut std::ffi::c_void) -> std::ffi::c_int {
        std::thread::sleep(std::time::Duration::from_millis(5));
        0
    }
    // A slow database.
    // SAFETY: the handler takes no data and is removed again below.
    unsafe { rusqlite::ffi::sqlite3_progress_handler(conn.handle(), 50, Some(slow), std::ptr::null_mut()) };
    assert!(drain_step(conn, &v.scope.vault_id).unwrap());
    // SAFETY: as above.
    unsafe { rusqlite::ffi::sqlite3_progress_handler(conn.handle(), 0, None, std::ptr::null_mut()) };
    let left = queued();
    assert!(left > 0 && left <= (PURGE_BATCH - PURGE_STEP) as i64, "{left} left");
    drain(conn, &v.scope.vault_id).unwrap();
    assert_eq!(queued(), 0);
}

/// Writers that do not wait on the mutation lock get in between batches.
#[test]
fn draining_pauses_between_its_transactions() {
    let v = Vault::new(0);
    let conn = &v.db.conn;
    for i in 0..PURGE_BATCH * 6 {
        conn.execute(
            "INSERT INTO purge_queue(vault_id,folder,path) VALUES(?1,0,?2)",
            params![v.scope.vault_id, v.path(&format!("gone/{i:04}.md"))],
        )
        .unwrap();
    }
    unsafe extern "C" fn committed(data: *mut std::ffi::c_void) -> std::ffi::c_int {
        // SAFETY: `data` is the vector registered below, which outlives the hook.
        unsafe { (*data.cast::<Vec<Instant>>()).push(Instant::now()) };
        0
    }
    let mut commits: Vec<Instant> = Vec::new();
    // SAFETY: the hook is removed again before `commits` is read.
    unsafe {
        let data = std::ptr::from_mut(&mut commits).cast();
        rusqlite::ffi::sqlite3_commit_hook(conn.handle(), Some(committed), data);
    }
    drain(conn, &v.scope.vault_id).unwrap();
    // SAFETY: as above.
    unsafe { rusqlite::ffi::sqlite3_commit_hook(conn.handle(), None, std::ptr::null_mut()) };
    assert!(commits.len() >= 6);
    let shortest = commits.windows(2).map(|pair| pair[1] - pair[0]).min().unwrap();
    assert!(shortest >= crate::resolver::STEP_PAUSE, "{shortest:?} between commits");
}

#[test]
fn a_busy_database_delays_a_delete_and_nothing_hidden_goes_unsaid() {
    let v = Vault::new(20);
    let conn = &v.db.conn;
    conn.busy_timeout(std::time::Duration::from_millis(20)).unwrap();
    let folders = [v.path("zz"), v.path("F")];
    for (folder, name) in folders.iter().zip(["zz", "F"]) {
        request(conn, &v.scope.vault_id, folder).unwrap();
        delete_files(&v, name);
    }
    // Another writer takes the database as the second folder is started.
    let first = std::cell::RefCell::new(None::<String>);
    let blocked = std::cell::Cell::new(false);
    let physical = |path: &str| {
        if folders.iter().any(|folder| folder == path) && !blocked.get() {
            let seen = first.borrow().clone();
            match seen {
                None => *first.borrow_mut() = Some(path.into()),
                Some(seen) if seen != path => {
                    blocked.set(true);
                    let other = Connection::open(&v.db_path).unwrap();
                    other.execute_batch("BEGIN IMMEDIATE").unwrap();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        drop(other);
                    });
                }
                Some(_) => {}
            }
        }
        PathBuf::from(path)
    };
    let (done, result) =
        finish_retrying(conn, &v.scope.vault_id, &v.root, &physical, &|| true);
    result.unwrap();
    assert!(blocked.get());
    assert_eq!(done.notes.len(), 25);
    let mut gone = done.folders.clone();
    gone.sort();
    assert_eq!(gone, ["F", "zz"]);
    assert_eq!(count(conn, "SELECT count(*) FROM purge_queue", &[]), 0);
}

#[test]
#[ignore = "timing: a folder of 10,000 notes"]
fn removing_ten_thousand_notes() {
    let v = Vault::new(10_000);
    let conn = &v.db.conn;
    let started = Instant::now();
    let hidden = hide_folder(&v, conn, "zz");
    let hide_time = started.elapsed();
    let started = Instant::now();
    let mut longest = std::time::Duration::ZERO;
    let mut step = Instant::now();
    while drain_step(conn, &v.scope.vault_id).unwrap() {
        longest = longest.max(step.elapsed());
        step = Instant::now();
    }
    println!(
        "hid {} notes in {hide_time:?}, removed their rows in {:?}, longest batch {longest:?}",
        hidden.notes.len(),
        started.elapsed()
    );

    let v = Vault::new(1_000);
    let low = format!("{}{}", v.path("zz"), std::path::MAIN_SEPARATOR);
    let ids: Vec<String> = v
        .db
        .conn
        .prepare("SELECT id FROM notes WHERE id>=?1 AND id<?2")
        .unwrap()
        .query_map(params![low, vault_tree::prefix_upper_bound(&low)], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let started = Instant::now();
    for id in &ids {
        crate::purge_deleted_note_rows(&v.db.conn, id);
    }
    println!("note by note: {} notes in {:?}", ids.len(), started.elapsed());
}

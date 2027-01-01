use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{params, Connection};

use super::*;
use crate::relocation::cost_tests::Vault;

fn same(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn trash_note(v: &Vault, rel: &str) -> Result<Item, String> {
    let path = PathBuf::from(v.path(rel));
    move_to_trash(&v.db.conn, &v.root, &path, &path, Kind::Note)
}

fn trash_folder(v: &Vault, rel: &str) -> Result<Item, String> {
    let path = PathBuf::from(v.path(rel));
    move_to_trash(&v.db.conn, &v.root, &path, &path, Kind::Folder)
}

fn bring_back(v: &Vault, id: &str) -> Result<Restored, String> {
    let restored = restore(&v.db.conn, &v.root, id, &same)?;
    repoint_rows(&v.db.conn, &v.scope.vault_id, &restored)?;
    Ok(restored)
}

fn add_history(conn: &Connection, path: &str, text: &str) {
    conn.execute(
        "INSERT INTO note_history_base(note_path,original_content) VALUES(?1,?2)",
        params![path, text],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO note_history_deltas(note_path,delta_patch) VALUES(?1,?2)",
        params![path, format!("+{text}")],
    )
    .unwrap();
}

fn history(conn: &Connection, path: &str) -> Option<String> {
    let base: Option<String> = conn
        .query_row(
            "SELECT original_content FROM note_history_base WHERE note_path=?1",
            [path],
            |r| r.get(0),
        )
        .ok();
    let deltas: i64 = conn
        .query_row(
            "SELECT count(*) FROM note_history_deltas WHERE note_path=?1",
            [path],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(base.is_some(), deltas > 0, "base and deltas move together");
    base
}

/// Without the rows the fixture itself fills in, under `zz`.
fn history_rows(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT (SELECT count(*) FROM note_history_base WHERE note_path NOT LIKE '%0001.md')
              + (SELECT count(*) FROM note_history_deltas WHERE note_path NOT LIKE '%0001.md')",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

/// Every file of the vault, the trash included, by content.
fn texts(root: &Path) -> Vec<String> {
    let mut texts: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file() && e.file_name() != "record.json")
        .map(|e| fs::read_to_string(e.path()).unwrap())
        .collect();
    texts.sort();
    texts
}

fn files(root: &Path) -> BTreeMap<String, String> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || e.file_name() != ".prism")
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            (
                crate::vault_tree::relative_slashes(root, e.path()).unwrap(),
                fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_deleted_note_comes_back_with_its_history() {
    let v = Vault::new(0);
    let path = v.path("F/n1.md");
    add_history(&v.db.conn, &path, "earlier");
    let before = fs::read_to_string(&path).unwrap();

    let item = trash_note(&v, "F/n1.md").unwrap();
    assert!(!Path::new(&path).exists());
    assert_eq!(item.title, "n1");
    assert_eq!(item.original_path, "F/n1.md");
    assert_eq!((item.note_count, item.size), (1, before.len() as u64));
    assert_eq!(list(&v.root).unwrap(), vec![item.clone()]);
    // Nothing is left under the path a new note may take.
    assert_eq!(history(&v.db.conn, &path), None);

    let back = bring_back(&v, &item.id).unwrap();
    assert_eq!(crate::path_util::path_id(&back.logical), path);
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    assert_eq!(history(&v.db.conn, &path).as_deref(), Some("earlier"));
    assert_eq!(list(&v.root).unwrap(), vec![]);
    assert_eq!(history_rows(&v.db.conn), 2);
}

#[test]
fn a_deleted_folder_comes_back_whole() {
    let v = Vault::new(0);
    fs::create_dir_all(v.root.join("F/Empty/Deeper")).unwrap();
    fs::create_dir_all(v.root.join("F/.hidden")).unwrap();
    fs::write(v.root.join("F/.hidden/x"), "hidden text").unwrap();
    fs::write(v.root.join("F/picture.bin"), "not a note").unwrap();
    add_history(&v.db.conn, &v.path("F/n2.md"), "two");
    let before = files(&v.root);

    let item = trash_folder(&v, "F").unwrap();
    assert!(!v.root.join("F").exists());
    assert_eq!(item.note_count, 5);
    assert_eq!(item.kind, Kind::Folder);

    bring_back(&v, &item.id).unwrap();
    assert_eq!(files(&v.root), before);
    assert!(v.root.join("F/Empty/Deeper").is_dir());
    assert_eq!(history(&v.db.conn, &v.path("F/n2.md")).as_deref(), Some("two"));
}

#[test]
fn restore_never_overwrites() {
    let v = Vault::new(0);
    add_history(&v.db.conn, &v.path("D.md"), "old");
    let first = trash_note(&v, "D.md").unwrap();
    fs::write(v.root.join("D.md"), "second").unwrap();
    add_history(&v.db.conn, &v.path("D.md"), "new");
    let second = trash_note(&v, "D.md").unwrap();
    // Another letter case is the same name where the file system says so.
    fs::write(v.root.join("d.MD"), "third").unwrap();

    let one = bring_back(&v, &second.id).unwrap();
    let two = bring_back(&v, &first.id).unwrap();
    assert_eq!(fs::read_to_string(v.root.join("d.MD")).unwrap(), "third");
    assert_eq!(fs::read_to_string(&two.logical).unwrap(), "# D\n\n[[L]]");
    assert_eq!(fs::read_to_string(&one.logical).unwrap(), "second");
    assert!(one.item.original_path.starts_with('D'));
    assert_ne!(one.logical, two.logical);
    assert!(two.logical.to_string_lossy().contains("(restored"));
    assert_eq!(history(&v.db.conn, &crate::path_util::path_id(&two.logical)).as_deref(), Some("old"));
    assert_eq!(history(&v.db.conn, &crate::path_util::path_id(&one.logical)).as_deref(), Some("new"));

    // A folder whose name is taken.
    let folder = trash_folder(&v, "F").unwrap();
    fs::create_dir_all(v.root.join("F")).unwrap();
    let back = bring_back(&v, &folder.id).unwrap();
    assert_eq!(crate::path_util::path_id(&back.logical), v.path("F (restored)"));
    assert!(v.root.join("F (restored)/n0.md").is_file());
    assert_eq!(fs::read_dir(v.root.join("F")).unwrap().count(), 0);
}

#[test]
fn the_original_folder_is_made_again() {
    let v = Vault::new(0);
    let item = trash_note(&v, "M/m.md").unwrap();
    fs::remove_dir(v.root.join("M")).unwrap();
    bring_back(&v, &item.id).unwrap();
    assert!(v.root.join("M/m.md").is_file());

    // A file has taken the folder's name: nothing is lost and it says so.
    let item = trash_note(&v, "M/m.md").unwrap();
    fs::remove_dir(v.root.join("M")).unwrap();
    fs::write(v.root.join("M"), "in the way").unwrap();
    assert!(bring_back(&v, &item.id).is_err());
    assert_eq!(list(&v.root).unwrap().len(), 1);
}

#[test]
fn unicode_long_paths_and_read_only_files() {
    let v = Vault::new(0);
    let deep: String = ["அறத்துப்பால் 知識 ".repeat(6).trim(); 3].join("/");
    let rel = format!("{deep}/{}.md", "é".repeat(90));
    let path = v.root.join(&rel);
    assert!(path.as_os_str().len() > 260);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "long").unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    let item = trash_note(&v, &rel).unwrap();
    assert!(!path.exists());
    fs::write(&path, "newer").unwrap();
    let back = bring_back(&v, &item.id).unwrap();
    assert_eq!(fs::read_to_string(&back.logical).unwrap(), "long");
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer");
    assert!(fs::metadata(&back.logical).unwrap().permissions().readonly());

    // Read-only files can be removed for good.
    let item = move_to_trash(&v.db.conn, &v.root, &back.logical, &back.logical, Kind::Note).unwrap();
    delete_forever(&v.db.conn, &v.root, &item.id).unwrap();
    assert_eq!(list(&v.root).unwrap(), vec![]);
}

#[test]
fn an_interrupted_delete_never_loses_text_or_history() {
    for point in ["recorded", "history", "moved"] {
        for (rel, kind) in [("D.md", Kind::Note), ("F", Kind::Folder)] {
            let v = Vault::new(0);
            let note = if kind == Kind::Note { "D.md" } else { "F/n3.md" };
            add_history(&v.db.conn, &v.path(note), "kept");
            let all = texts(&v.root);
            let path = PathBuf::from(v.path(rel));

            crash_at(Some(point));
            assert!(move_to_trash(&v.db.conn, &v.root, &path, &path, kind).is_err(), "{point}");
            crash_at(None);
            recover(&v.db.conn, &v.root);

            assert_eq!(texts(&v.root), all, "{point} {rel}");
            if point == "moved" {
                // Completed: it is in the list, and comes back with its history.
                let items = list(&v.root).unwrap();
                assert_eq!(items.len(), 1);
                assert_eq!(history(&v.db.conn, &v.path(note)), None);
                bring_back(&v, &items[0].id).unwrap();
            } else {
                assert_eq!(list(&v.root).unwrap(), vec![], "{point} {rel}");
                assert_eq!(fs::read_dir(v.root.join(".prism/trash")).unwrap().count(), 0);
            }
            assert!(v.root.join(note).is_file());
            assert_eq!(history(&v.db.conn, &v.path(note)).as_deref(), Some("kept"), "{point} {rel}");
        }
    }
}

#[test]
fn an_interrupted_restore_never_loses_text_or_history() {
    for point in ["marked", "moved-back", "history-back"] {
        let v = Vault::new(0);
        add_history(&v.db.conn, &v.path("D.md"), "kept");
        let item = trash_note(&v, "D.md").unwrap();
        fs::write(v.root.join("D.md"), "in the way").unwrap();
        let all = texts(&v.root);

        crash_at(Some(point));
        assert!(bring_back(&v, &item.id).is_err(), "{point}");
        crash_at(None);
        recover(&v.db.conn, &v.root);
        assert_eq!(texts(&v.root), all, "{point}");

        let restored = v.root.join("D (restored).md");
        if point == "marked" {
            bring_back(&v, &item.id).unwrap();
        }
        assert_eq!(list(&v.root).unwrap(), vec![], "{point}");
        assert!(restored.is_file(), "{point}");
        assert_eq!(history(&v.db.conn, &v.path("D (restored).md")).as_deref(), Some("kept"), "{point}");
    }
}

#[test]
fn a_record_that_cannot_be_read_keeps_the_file() {
    let v = Vault::new(0);
    let item = trash_note(&v, "D.md").unwrap();
    fs::write(v.root.join(".prism/trash").join(&item.id).join("record.json"), "{broken").unwrap();
    recover(&v.db.conn, &v.root);
    assert_eq!(expire(&v.db.conn, &v.root, i64::MAX), 0);
    let items = list(&v.root).unwrap();
    assert_eq!((items[0].title.as_str(), items[0].original_path.as_str()), ("D", "D.md"));
    bring_back(&v, &items[0].id).unwrap();
    assert!(v.root.join("D.md").is_file());
}

#[test]
fn only_items_older_than_thirty_days_are_removed() {
    let v = Vault::new(0);
    add_history(&v.db.conn, &v.path("D.md"), "d");
    add_history(&v.db.conn, &v.path("T.md"), "t");
    let old = trash_note(&v, "D.md").unwrap();
    let recent = trash_note(&v, "T.md").unwrap();
    let now = old.deleted_at + 30 * 86_400 + 1;
    let record = v.root.join(".prism/trash").join(&recent.id).join("record.json");
    let text = fs::read_to_string(&record).unwrap();
    fs::write(&record, text.replace(&format!("\"deletedAt\":{}", recent.deleted_at), &format!("\"deletedAt\":{now}"))).unwrap();

    assert_eq!(expire(&v.db.conn, &v.root, now), 1);
    let left = list(&v.root).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, recent.id);
    assert_eq!(history_rows(&v.db.conn), 2, "the removed note's history went with it");
}

#[test]
fn delete_for_good_and_empty() {
    let v = Vault::new(0);
    add_history(&v.db.conn, &v.path("F/n0.md"), "x");
    add_history(&v.db.conn, &v.path("L.md"), "live");
    let one = trash_folder(&v, "F").unwrap();
    trash_note(&v, "D.md").unwrap();
    trash_note(&v, "T.md").unwrap();
    delete_forever(&v.db.conn, &v.root, &one.id).unwrap();
    assert_eq!(list(&v.root).unwrap().len(), 2);
    assert_eq!(history_rows(&v.db.conn), 2);
    empty(&v.db.conn, &v.root).unwrap();
    assert_eq!(list(&v.root).unwrap(), vec![]);
    assert_eq!(fs::read_dir(v.root.join(".prism/trash")).unwrap().count(), 0);
    assert_eq!(history(&v.db.conn, &v.path("L.md")).as_deref(), Some("live"));
}

#[test]
fn nothing_outside_the_vault_is_touched() {
    let v = Vault::new(0);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("o.md"), "outside").unwrap();
    let conn = &v.db.conn;

    for path in [
        v.root.join(".."),
        v.root.join("F").join("..").join("..").join("x.md"),
        v.root.clone(),
        outside.path().join("o.md"),
        v.root.join(".prism"),
    ] {
        assert!(move_to_trash(conn, &v.root, &path, &path, Kind::Folder).is_err(), "{path:?}");
    }
    for id in ["..", "../..", "a/b", "", "C:\\x"] {
        assert!(bring_back(&v, id).is_err(), "{id}");
        assert!(delete_forever(conn, &v.root, id).is_err(), "{id}");
    }

    // A record that points outside.
    let item = trash_note(&v, "D.md").unwrap();
    let record = v.root.join(".prism/trash").join(&item.id).join("record.json");
    let text = fs::read_to_string(&record).unwrap();
    for bad in ["../D.md", "C:/D.md", "/D.md", ".prism/D.md"] {
        fs::write(&record, text.replace("\"D.md\"", &format!("\"{bad}\""))).unwrap();
        assert!(bring_back(&v, &item.id).is_err(), "{bad}");
    }
    fs::write(&record, &text).unwrap();

    link_dir(outside.path(), &v.root.join("J"));
    // Through a link that leads out of the vault.
    let through = v.root.join("J/o.md");
    assert!(move_to_trash(conn, &v.root, &through, &through, Kind::Note).is_err());
    // The link itself goes, what it points to stays, also when removed for good.
    let link = v.root.join("J");
    let item = move_to_trash(conn, &v.root, &link, &link, Kind::Folder).unwrap();
    assert_eq!((item.note_count, item.size), (0, 0));
    delete_forever(conn, &v.root, &item.id).unwrap();
    // A link inside a removed folder is not followed either.
    link_dir(outside.path(), &v.root.join("F/J"));
    let item = trash_folder(&v, "F").unwrap();
    delete_forever(conn, &v.root, &item.id).unwrap();
    // Restoring into a folder that has become a link out of the vault.
    fs::create_dir_all(v.root.join("M2")).unwrap();
    fs::write(v.root.join("M2/k.md"), "k").unwrap();
    let item = trash_note(&v, "M2/k.md").unwrap();
    fs::remove_dir(v.root.join("M2")).unwrap();
    link_dir(outside.path(), &v.root.join("M2"));
    assert!(bring_back(&v, &item.id).is_err());

    assert_eq!(fs::read_to_string(outside.path().join("o.md")).unwrap(), "outside");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);

    assert!(in_trash(Path::new(".prism/trash/abc")));
    assert!(in_trash(Path::new(".PRISM/Trash")));
    assert!(!in_trash(Path::new(".prism/research")));
    assert!(crate::knowledge::operations::validate(&v.root, &v.root.join(".prism/trash/a.md")).is_err());
    assert!(crate::engine::indexer::is_hidden_under(&v.root, &v.root.join(".prism/trash/x/item/a.md")));
}

fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // A junction needs no privilege, unlike a symlink.
        let plain = crate::path_util::path_id(target);
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(crate::path_util::path_id(link))
            .arg(plain)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

#[cfg(windows)]
#[test]
fn a_locked_file_deletes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let v = Vault::new(0);
    add_history(&v.db.conn, &v.path("F/n0.md"), "x");
    let all = texts(&v.root);
    // Shared for reading only: it cannot be moved while it is open.
    let _open = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(v.root.join("F/n0.md"))
        .unwrap();
    for (rel, kind) in [("F/n0.md", Kind::Note), ("F", Kind::Folder)] {
        let path = PathBuf::from(v.path(rel));
        let error = move_to_trash(&v.db.conn, &v.root, &path, &path, kind).unwrap_err();
        assert!(error.contains("Nothing was deleted"), "{error}");
    }
    assert_eq!(texts(&v.root), all);
    assert_eq!(list(&v.root).unwrap(), vec![]);
    assert_eq!(history(&v.db.conn, &v.path("F/n0.md")).as_deref(), Some("x"));
}

#[test]
fn a_restored_folder_is_found_again() {
    let v = Vault::new(0);
    let conn = &v.db.conn;
    let count = |sql: &str, path: &str| -> i64 { conn.query_row(sql, [path], |r| r.get(0)).unwrap() };
    let found = "SELECT count(*) FROM knowledge_fts f JOIN knowledge_notes n ON n.id=f.note_id
                 WHERE n.path=?1 AND n.deleted=0 AND f.block_id<>'__meta__'";
    let note_id = "SELECT id FROM knowledge_notes WHERE path=?1";
    let id_before: String = conn.query_row(note_id, [v.path("F/n0.md")], |r| r.get(0)).unwrap();
    let blocks = count(found, &v.path("F/n0.md"));
    assert!(blocks > 0);

    for name_taken in [false, true] {
        let from = v.path("F/n0.md");
        let folder = PathBuf::from(v.path("F"));
        let item = move_to_trash(conn, &v.root, &folder, &folder, Kind::Folder).unwrap();
        // What the command does to the rows.
        crate::purge::request(conn, &v.scope.vault_id, &v.path("F")).unwrap();
        crate::purge::finish(conn, &v.scope.vault_id, &v.root, &|p| PathBuf::from(p)).unwrap();
        assert_eq!(count(found, &from), 0);
        if name_taken {
            fs::create_dir_all(&folder).unwrap();
        }
        let back = bring_back(&v, &item.id).unwrap();
        let folder_id = crate::path_util::path_id(&back.logical);
        crate::engine::indexer::index_vault_subtrees_with_conn(
            &v.root,
            conn,
            &v.scope,
            &[folder_id],
            None,
            None,
        )
        .unwrap();
        let path = crate::path_util::path_id(&back.logical.join("n0.md"));
        assert_eq!(count(found, &path), blocks, "searchable again");
        assert_eq!(count("SELECT count(*) FROM notes WHERE id=?1", &path), 1);
        let id: String = conn.query_row(note_id, [&path], |r| r.get(0)).unwrap();
        assert_eq!(id, id_before, "notebooks still find the note");
        if name_taken {
            break;
        }
    }
}

#[test]
fn a_folder_of_ten_thousand_notes() {
    let v = Vault::new(0);
    let dir = v.root.join("Big");
    for i in 0..10_000 {
        let folder = dir.join(format!("{:02}", i % 100));
        if i < 100 {
            fs::create_dir_all(&folder).unwrap();
        }
        fs::write(folder.join(format!("{i}.md")), "# note").unwrap();
    }
    v.db.conn.execute_batch("BEGIN").unwrap();
    for i in 0..10_000 {
        add_history(&v.db.conn, &v.path(&format!("Big/{:02}/{i}.md", i % 100)), "h");
    }
    v.db.conn.execute_batch("COMMIT").unwrap();

    let started = Instant::now();
    assert_eq!(measure(&dir).0, 10_000);
    let measured = started.elapsed();
    let started = Instant::now();
    let item = trash_folder(&v, "Big").unwrap();
    let deleted = started.elapsed();
    let started = Instant::now();
    assert_eq!(list(&v.root).unwrap().len(), 1);
    let listed = started.elapsed();
    let started = Instant::now();
    recover(&v.db.conn, &v.root);
    let recovered = started.elapsed();
    let started = Instant::now();
    bring_back(&v, &item.id).unwrap();
    let restored = started.elapsed();
    let item2 = trash_folder(&v, "Big").unwrap();
    let started = Instant::now();
    delete_forever(&v.db.conn, &v.root, &item2.id).unwrap();
    println!(
        "10,000 notes: count and size {measured:?}, delete {deleted:?}, list {listed:?}, recover {recovered:?}, restore {restored:?}, delete for good {:?}",
        started.elapsed()
    );
    assert_eq!(item.note_count, 10_000);
    assert_eq!(history_rows(&v.db.conn), 0);
}

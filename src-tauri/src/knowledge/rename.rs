//! A note or folder renamed on disk: its rows follow all at once, or the file
//! goes back.

use super::{late_index, Scope};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// The outcome of the database work for a rename of `old` to `new`. When it
/// failed, the file goes back and the error stands. `None` when it cannot go
/// back: the rename then holds and its rows have to follow later.
pub(crate) fn or_put_back<T>(
    outcome: Result<T, String>,
    old: &Path,
    new: &Path,
) -> Result<Option<T>, String> {
    let error = match outcome {
        Ok(done) => return Ok(Some(done)),
        Err(error) => error,
    };
    for path in [old, new] {
        crate::engine::indexer::suppress_self_write(path, crate::engine::indexer::SELF_WRITE_MASK_MS);
    }
    if put_back(new, old) {
        return Err(error);
    }
    log::error!("The renamed {} keeps its new name: {error}", new.display());
    Ok(None)
}

/// Renames `new` to `old` again, unless something else is at `old` by now.
pub(crate) fn put_back(new: &Path, old: &Path) -> bool {
    let key = |path: &Path| crate::path_util::compare_key(&crate::path_util::path_id(path));
    if key(new) != key(old) {
        return move_without_replacing(new, old);
    }
    // Only the letter case differs: by way of another name.
    let aside = crate::temp_sibling_path(new);
    if !move_without_replacing(new, &aside) {
        return false;
    }
    if move_without_replacing(&aside, old) {
        return true;
    }
    if !move_without_replacing(&aside, new) {
        log::error!("A renamed file was left at {}", aside.display());
    }
    false
}

#[cfg(windows)]
fn move_without_replacing(from: &Path, to: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    // The verbatim spelling of the folder takes long paths.
    let wide = |path: &Path| -> Vec<u16> {
        let spelled = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => std::fs::canonicalize(parent)
                .map(|parent| parent.join(name))
                .unwrap_or_else(|_| path.to_path_buf()),
            _ => path.to_path_buf(),
        };
        spelled.as_os_str().encode_wide().chain(Some(0)).collect()
    };
    let (from, to) = (wide(from), wide(to));
    // Without `MOVEFILE_REPLACE_EXISTING` an existing target is an error.
    unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) != 0 }
}

#[cfg(not(windows))]
fn move_without_replacing(from: &Path, to: &Path) -> bool {
    !to.exists() && std::fs::rename(from, to).is_ok()
}

pub(crate) struct Moved {
    note_id: String,
    changed: bool,
}

/// Carries every row of the note `old_id` to `new_id`, whose file is `file`, in
/// one transaction.
pub(crate) fn move_note_rows(
    conn: &Connection,
    scope: &Scope,
    old_id: &str,
    new_id: &str,
    file: &Path,
) -> Result<Moved, String> {
    conn.busy_timeout(late_index::WRITTEN_WAIT)
        .map_err(|e| e.to_string())?;
    let markdown = crate::path_util::is_markdown_path(Path::new(new_id));
    let content = if markdown {
        std::fs::read_to_string(file).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    let aliases = crate::watcher::extract_aliases(&content);
    let title = Path::new(new_id)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(file);
    let new_parent = crate::vault_tree::note_parent_rel(&scope.root, new_id);

    // Not `begin_immediate`, which waits out an index build of any length.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;
    let old_parent: String = tx
        .query_row(
            "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
            params![old_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| crate::vault_tree::note_parent_rel(&scope.root, old_id));
    super::move_path_in_tx(&tx, old_id, new_id)?;
    let mut moved = Moved {
        note_id: String::new(),
        changed: false,
    };
    if markdown {
        let canonical = crate::path_util::canonicalize_lenient(Path::new(new_id))?;
        (moved.note_id, moved.changed) = super::sync_in_tx(
            &tx,
            &scope.vault_id,
            &canonical.to_string_lossy(),
            &content,
        )?;
    }
    crate::db::upsert_note_with_stat_in_tx(
        &tx,
        new_id,
        &title,
        new_id,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&new_parent),
    )?;
    let _ = crate::db::sync_note_tags_in_tx(&tx, new_id, &content);
    let _ =
        crate::db::update_links_flat_in_tx(&tx, new_id, &crate::db::extract_applied_links(&content));
    // Embeddings move before the old notes row goes, whose FK cascade would
    // drop them.
    crate::move_note_embedding_rows(&tx, old_id, new_id)?;
    crate::drop_moved_note_row(&tx, old_id, new_id);
    for sql in [
        "UPDATE backlinks SET source_path=?1 WHERE source_path=?2",
        "UPDATE backlinks SET target_path=?1 WHERE target_path=?2",
        "UPDATE OR REPLACE links SET source=?1 WHERE source=?2",
    ] {
        let _ = tx.execute(sql, params![new_id, old_id]);
    }
    let root_key = crate::vault_tree::vault_root_key(&scope.root);
    let _ = crate::vault_tree::move_folder_note_count(&tx, &root_key, &old_parent, &new_parent);
    tx.commit().map_err(|e| e.to_string())?;
    crate::db::note_graph_changed();
    Ok(moved)
}

/// Tells the window about a moved note.
pub(crate) fn announce_note(
    app: &tauri::AppHandle,
    conn: &Connection,
    scope: &Scope,
    old_id: &str,
    new_id: &str,
    moved: &Moved,
) {
    crate::bump_dictionary_revision(app);
    let _ = super::publish_path_change(app, conn, new_id);
    if moved.changed {
        let _ = super::emit(app, conn, &scope.vault_id, "note_changed", &moved.note_id);
    }
    let rel = |id: &str| {
        crate::vault_tree::relative_slashes(&scope.root, Path::new(id)).unwrap_or_default()
    };
    let mut draft = crate::vault_tree::VaultTreeDeltaDraft::new("moved");
    draft.moved_entries.push(crate::vault_tree::VaultTreeDeltaMove {
        kind: "note".into(),
        old_relative_path: rel(old_id),
        new_relative_path: rel(new_id),
    });
    let root_key = crate::vault_tree::vault_root_key(&scope.root);
    crate::vault_tree::emit_delta_best_effort(app, Some(conn), &scope.root, &root_key, draft);
}

/// Moves the rows of a note that keeps its new name, once the database lets it.
pub(crate) fn note_later(app: &tauri::AppHandle, root: &Path, old_id: &str, new_id: &str) {
    let (old_id, new_id) = (old_id.to_string(), new_id.to_string());
    let view = app.clone();
    let key = format!("rename:{old_id}>{new_id}");
    late_index::later(app, root, key, move |conn, scope| {
        let file = late_index::Host::file(&view, scope, Path::new(&new_id));
        let moved = move_note_rows(conn, scope, &old_id, &new_id, &file)?;
        announce_note(&view, conn, scope, &old_id, &new_id, &moved);
        Ok(())
    });
}

/// The two ends of a folder rename: index ids and vault-relative paths.
#[derive(Clone)]
pub(crate) struct FolderMove {
    pub old_prefix: String,
    pub new_prefix: String,
    pub old_rel: String,
    pub new_rel: String,
}

/// Carries the rows of a moved folder along, all at once.
pub(crate) fn move_folder_rows(
    conn: &Connection,
    root: &Path,
    folder: &FolderMove,
) -> Result<Vec<String>, String> {
    conn.busy_timeout(late_index::WRITTEN_WAIT)
        .map_err(|e| e.to_string())?;
    // Fails within the limit instead of waiting out an index build.
    drop(
        rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?,
    );
    crate::vault_tree::move_folder_tree_rows(
        conn,
        &crate::vault_tree::vault_root_key(root),
        &folder.old_prefix,
        &folder.new_prefix,
        &folder.old_rel,
        &folder.new_rel,
    )
}

/// Tells the window about a moved folder.
pub(crate) fn announce_folder(
    app: &tauri::AppHandle,
    conn: &Connection,
    root: &Path,
    folder: &FolderMove,
    added_folders: Vec<String>,
) {
    let removed_folders: Vec<String> = added_folders
        .iter()
        .filter_map(|new_folder| {
            new_folder
                .strip_prefix(&folder.new_rel)
                .map(|suffix| format!("{}{suffix}", folder.old_rel))
        })
        .collect();
    crate::bump_dictionary_revision(app);
    let mut draft = crate::vault_tree::VaultTreeDeltaDraft::new("moved");
    draft.moved_entries.push(crate::vault_tree::VaultTreeDeltaMove {
        kind: "folder".into(),
        old_relative_path: folder.old_rel.clone(),
        new_relative_path: folder.new_rel.clone(),
    });
    draft.added_folders = added_folders;
    draft.removed_folders = removed_folders;
    let root_key = crate::vault_tree::vault_root_key(root);
    crate::vault_tree::emit_delta_best_effort(app, Some(conn), root, &root_key, draft);
}

/// Moves the rows of a folder that keeps its new name, once the database lets
/// it.
pub(crate) fn folder_later(app: &tauri::AppHandle, root: &Path, folder: FolderMove) {
    let view = app.clone();
    let key = format!("folder:{}>{}", folder.old_prefix, folder.new_prefix);
    let base = PathBuf::from(root);
    late_index::later(app, root, key, move |conn, _| {
        let added = move_folder_rows(conn, &base, &folder)?;
        announce_folder(&view, conn, &base, &folder, added);
        Ok(())
    });
}


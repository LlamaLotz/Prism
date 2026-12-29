use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use regex::Regex;
use rusqlite::params;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, oneshot};

use crate::db;
use crate::engine::indexer::{is_self_write, suppress_self_write, SELF_WRITE_MASK_MS};

const DEBOUNCE_MS: u64 = 500;

/// Directory-prefix self-write mask with TTL (used by relocation moves to
/// suppress the OS `notify` event storm for large folder moves).
pub fn mark_prefix(path: &Path) {
    crate::engine::indexer::mark_prefix(path);
}

/// Directory-prefix mask with a custom TTL in milliseconds.
pub fn suppress_prefix_self_write(path: &Path, delay_ms: u64) {
    crate::engine::indexer::suppress_prefix_self_write(path, delay_ms);
}

#[derive(serde::Serialize, Clone)]
pub struct VaultChangePayload {
    pub path: String,
    pub kind: String,
}

/// Starts a background watcher on `vault_path` that keeps the SQLite index
/// and backlink graph in sync with the files on disk.
pub fn start_vault_watcher(
    vault_path: String,
    app_handle: AppHandle,
    mut stop_rx: oneshot::Receiver<()>,
) -> Result<(), String> {
    let (tx, mut rx) = mpsc::channel::<Event>(256);

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            // Drop app-initiated writes (link footers, H1 syncs, rename
            // rewrites) so they never trigger a re-indexing loop. The mask is
            // cleared shortly after by `suppress_self_write`.
            if let Some(path) = event.paths.first() {
                if is_self_write(path) || crate::engine::indexer::is_hidden(path) {
                    return;
                }
            }
            let _ = tx.blocking_send(event);
        }
    })
    .map_err(|e| e.to_string())?;

    watcher
        .watch(Path::new(&vault_path), RecursiveMode::Recursive)
        .map_err(|e| e.to_string())?;

    // Keep the OS watcher alive for the lifetime of the task. Dropping it when
    // this setup function returns silently disables filesystem notifications.
    tauri::async_runtime::spawn(async move {
        let _watcher = watcher;
        let mut pending: HashMap<PathBuf, EventKind> = HashMap::new();
        let mut renames = Vec::new();

        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                event = rx.recv() => {
                    match event {
                        Some(ev) => {
                            if matches!(ev.kind, EventKind::Modify(ModifyKind::Name(RenameMode::Both))) && ev.paths.len() == 2 {
                                renames.push((ev.paths[0].clone(), ev.paths[1].clone()));
                            } else if let Some(path) = ev.paths.first().cloned() {
                                pending.insert(path, ev.kind);
                            }
                        }
                        None => break,
                    }
                }
                // 500ms debounce window: flushes once events quiet down. The
                // `if !pending.is_empty()` guard arms the timer only when work
                // exists, so the branch can never fire (and wake the task) while
                // the watcher is idle.
                _ = tokio::time::sleep(Duration::from_millis(DEBOUNCE_MS)), if !pending.is_empty() || !renames.is_empty() => {
                    let batch = std::mem::take(&mut pending);
                    let paired = std::mem::take(&mut renames);
                    let handle = app_handle.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        let Ok(_mutation)=crate::knowledge::operations::lock() else { return; };
                        for (from,to) in paired {if !is_self_write(&from) && !is_self_write(&to) && is_markdown(&from) && is_markdown(&to) {handle_rename(&handle,&from,&to);}}
                        process_batch(&handle, batch);
                    });
                }
            }
        }
    });

    Ok(())
}

fn process_batch(app_handle: &AppHandle, batch: HashMap<PathBuf, EventKind>) {
    let mut rename_from: Vec<PathBuf> = Vec::new();
    let mut rename_to: Vec<PathBuf> = Vec::new();
    let mut removes: Vec<PathBuf> = Vec::new();
    let mut changes: Vec<PathBuf> = Vec::new();

    for (path, kind) in batch {
        // Skip non-markdown files AND hidden/ignored paths (dot-prefixed
        // segments, the extractor's `note metadata/` sidecar folder).
        if is_self_write(&path) || !is_markdown(&path) || crate::engine::indexer::is_hidden(&path) {
            continue;
        }
        match kind {
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => rename_from.push(path),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => rename_to.push(path),
            EventKind::Remove(_) => removes.push(path),
            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any => changes.push(path),
            _ => {}
        }
    }

    // Split events have no reliable pairing after coalescing. Never guess based
    // on HashMap iteration order; canonical content matching handles unique moves.
    for p in &rename_from {
        handle_remove(app_handle, p);
    }
    for p in &rename_to {
        handle_change(app_handle, p);
    }

    for p in &removes {
        handle_remove(app_handle, p);
    }
    for p in &changes {
        handle_change(app_handle, p);
    }
}

fn is_markdown(path: &Path) -> bool {
    crate::path_util::is_markdown_path(path)
}

/// Indexes a created/modified note, rescans its mentions and updates backlinks.
fn handle_change(app_handle: &AppHandle, path: &Path) {
    // Filesystem reads need the native path; every SQLite/event identity uses
    // the canonical spelling so a watcher event cannot fork a note row.
    let path_str = crate::path_util::path_id(path);
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    let Some(title) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
        return;
    };

    let Ok(conn) = db::init_db(app_handle) else {
        return;
    };
    let scope = crate::knowledge::current(app_handle).ok();
    let existed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
            params![path_str],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let old_aliases: Vec<String> = conn
        .prepare("SELECT alias FROM aliases WHERE note_id=?1")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map(params![path_str], |r| r.get::<_, String>(0))
                .ok()
                .map(|rows| {
                    let mut list: Vec<String> = rows.filter_map(Result::ok).collect();
                    list.sort();
                    list
                })
        })
        .unwrap_or_default();

    if let Err(error) = crate::knowledge::sync_file(app_handle, path, &content) {
        log::error!("Knowledge update: {error}");
    }
    let aliases = extract_aliases(&content);
    let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(path);
    let parent_rel = scope
        .as_ref()
        .map(|s| crate::vault_tree::note_parent_rel(&s.root, &path_str))
        .unwrap_or_default();
    if db::upsert_note_with_stat(
        &conn,
        &path_str,
        &title,
        &path_str,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&parent_rel),
    )
    .is_err()
    {
        return;
    }
    let _ = db::sync_note_tags(&conn, &path_str, &content);

    if let Some(scope) = scope.as_ref() {
        if let Some(linker) = crate::autosave_linker(app_handle, &conn, &scope.vault_id) {
            let mentions = linker.find_mentions(&content, Some(&path_str));
            let _ = db::update_backlinks(&conn, &path_str, &mentions, &content);
        }
        let targets = db::extract_applied_links(&content);
        let _ = db::update_links_flat(&conn, &path_str, &targets);
        let root_key = crate::vault_tree::vault_root_key(&scope.root);
        let added = if !existed {
            crate::vault_tree::adjust_folder_note_count(&conn, &root_key, &parent_rel, 1)
                .unwrap_or_default()
        } else {
            crate::vault_tree::ensure_folder_chain(&conn, &root_key, &parent_rel)
                .unwrap_or_default()
        };
        let mut new_aliases: Vec<String> = aliases
            .iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        new_aliases.sort();
        if !existed || old_aliases != new_aliases {
            crate::bump_dictionary_revision(app_handle);
        }
        if !existed {
            let relative_path =
                crate::vault_tree::relative_slashes(&scope.root, Path::new(&path_str))
                    .unwrap_or_default();
            let updated_at = mtime_ns.map(|ns| ns / 1_000_000_000).unwrap_or(0);
            let mut draft = crate::vault_tree::VaultTreeDeltaDraft::new("created");
            draft
                .added_notes
                .push(crate::vault_tree::VaultTreeDeltaNote {
                    path: path_str.clone(),
                    relative_path,
                    title: title.clone(),
                    updated_at,
                });
            draft.added_folders = added;
            crate::vault_tree::emit_delta_best_effort(
                app_handle,
                Some(&conn),
                &scope.root,
                &root_key,
                draft,
            );
        }
    }

    let _ = app_handle.emit(
        "vault-changed",
        VaultChangePayload {
            path: path_str,
            kind: "modified".to_string(),
        },
    );
}

/// Removes a deleted note from the index and clears its graph edges.
fn handle_remove(app_handle: &AppHandle, path: &Path) {
    let path_str = crate::path_util::path_id(path);

    if let Ok(conn) = db::init_db(app_handle) {
        let parent_rel: Option<String> = conn
            .query_row(
                "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
                params![path_str],
                |r| r.get(0),
            )
            .ok();
        let _ = crate::knowledge::remove(&conn, &path_str);
        let _ = crate::knowledge::publish_path_change(app_handle, &conn, &path_str);
        let _ = conn.execute("DELETE FROM notes WHERE id = ?1", params![path_str]);
        let _ = conn.execute(
            "DELETE FROM backlinks WHERE source_path = ?1 OR target_path = ?1",
            params![path_str],
        );
        let _ = conn.execute(
            "DELETE FROM links WHERE source = ?1 OR target = ?1",
            params![path_str],
        );
        let _ = conn.execute(
            "DELETE FROM resolved_graph_edges WHERE source = ?1 OR target = ?1",
            params![path_str],
        );
        if let Ok(scope) = crate::knowledge::current(app_handle) {
            let root_key = crate::vault_tree::vault_root_key(&scope.root);
            if let Some(parent) = parent_rel {
                let _ = crate::vault_tree::adjust_folder_note_count(
                    &conn, &root_key, &parent, -1,
                );
            }
            // Watcher-driven deletions are external changes; publish the delta.
            let mut draft = crate::vault_tree::VaultTreeDeltaDraft::new("deleted");
            draft.removed_paths.push(path_str.clone());
            crate::vault_tree::emit_delta_best_effort(
                app_handle,
                Some(&conn),
                &scope.root,
                &root_key,
                draft,
            );
        }
        crate::bump_dictionary_revision(app_handle);
    }

    let _ = app_handle.emit(
        "vault-changed",
        VaultChangePayload {
            path: path_str,
            kind: "removed".to_string(),
        },
    );
}

/// Refactors every `[[Old Title]]` / `[[Old Title|Alias]]` reference across
/// the vault when a note is renamed, and updates the graph accordingly.
fn handle_rename(app_handle: &AppHandle, from: &Path, to: &Path) {
    let old_path = crate::path_util::path_id(from);
    let new_path = crate::path_util::path_id(to);
    let Some(old_title) = from.file_stem().map(|s| s.to_string_lossy().to_string()) else {
        return;
    };
    let Some(new_title) = to.file_stem().map(|s| s.to_string_lossy().to_string()) else {
        return;
    };

    let Ok(conn) = db::init_db(app_handle) else {
        return;
    };

    let _ = crate::knowledge::move_path(&conn, &old_path, &new_path);
    let _ = crate::knowledge::publish_path_change(app_handle, &conn, &new_path);

    // 1. Find every source note that links to the old note
    let mut sources: Vec<String> = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT source_path FROM backlinks WHERE target_path = ?1")
    {
        if let Ok(rows) = stmt.query_map(params![old_path], |row| row.get::<_, String>(0)) {
            for row in rows.flatten() {
                sources.push(row);
            }
        }
    }

    // 2. Rewrite [[Old Title]] and [[Old Title|Alias]] to the new title
    let pattern = format!(
        r"\[\[{}\|([^\]]*)\]\]|\[\[{}\]\]",
        regex::escape(&old_title),
        regex::escape(&old_title)
    );
    let Ok(re) = Regex::new(&pattern) else {
        return;
    };
    for src in &sources {
        let Ok(content) = std::fs::read_to_string(src) else {
            continue;
        };
        let updated = re
            .replace_all(&content, |caps: &regex::Captures| {
                if let Some(alias) = caps.get(1) {
                    format!("[[{}|{}]]", new_title, alias.as_str())
                } else {
                    format!("[[{}]]", new_title)
                }
            })
            .to_string();
        if updated != content {
            // Mask this rewrite so the watcher doesn't re-index every source
            // note (and re-write) in a loop during a rename.
            suppress_self_write(Path::new(&src), SELF_WRITE_MASK_MS);
            if std::fs::write(src, &updated).is_ok() {
                let _ = crate::knowledge::sync_file(app_handle, Path::new(src), &updated);
            }
        }
    }

    // 3. Re-point every graph edge to the new note
    let _ = conn.execute(
        "UPDATE backlinks SET target_path = ?1 WHERE target_path = ?2",
        params![new_path, old_path],
    );
    let _ = conn.execute(
        "UPDATE backlinks SET source_path = ?1 WHERE source_path = ?2",
        params![new_path, old_path],
    );
    let _ = conn.execute(
        "UPDATE links SET target = ?1 WHERE target = ?2",
        params![new_path, old_path],
    );
    let _ = conn.execute(
        "UPDATE links SET source = ?1 WHERE source = ?2",
        params![new_path, old_path],
    );

    // 4. Move the note row (id is the primary key; flip FK enforcement for the swap)
    let _ = conn.execute_batch("PRAGMA foreign_keys = OFF");
    let _ = conn.execute(
        "UPDATE notes SET id = ?1, title = ?2, path = ?3 WHERE id = ?4",
        params![new_path, new_title, new_path, old_path],
    );
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON");

    // 5. Re-point semantic rows (keyed by note path) so the renamed note keeps
    //    its embeddings instead of leaving ghost block suggestions behind.
    let _ = conn.execute(
        "UPDATE embeddings SET note_id = ?1 WHERE note_id = ?2",
        params![new_path, old_path],
    );
    let _ = conn.execute(
        "UPDATE block_embeddings SET note_id = ?1 WHERE note_id = ?2",
        params![new_path, old_path],
    );

    // 6. Re-index the renamed note's own outgoing links
    handle_change(app_handle, to);

    let _ = app_handle.emit(
        "vault-changed",
        VaultChangePayload {
            path: new_path,
            kind: "renamed".to_string(),
        },
    );
}

/// Lightweight regex-based YAML frontmatter alias extractor.
/// Supports both inline (`aliases: [A, B]`, `aliases: A, B`) and
/// block list (`aliases:\n  - A\n  - B`) forms.
pub fn extract_aliases(content: &str) -> Vec<String> {
    crate::note_properties::list(content, "aliases")
}

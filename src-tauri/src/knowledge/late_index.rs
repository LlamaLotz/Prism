//! Index work for a note whose file is already written. Once the file is on
//! disk the save has succeeded: a busy database only makes its rows come later,
//! from whatever the file holds by then. Needs no watcher.

use super::Scope;
use rusqlite::{params, Connection};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The longest a command whose file is written waits for the database, with
/// the mutation lock held, before it leaves the index work for later.
pub(crate) const WRITTEN_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1_000 });
/// A later try gives up this soon, so that it does not keep saves waiting.
const LATE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 100 });

static PENDING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub(crate) trait Host: Clone + Send + 'static {
    fn open(&self) -> Result<Connection, String>;
    /// The open vault.
    fn scope(&self) -> Result<Scope, String>;
    /// Where the file of the note at `logical` is now.
    fn file(&self, scope: &Scope, logical: &Path) -> PathBuf;
    /// Tells the window what `index_note` changed.
    fn announce(&self, conn: &Connection, scope: &Scope, done: &Indexed) -> Result<(), String>;
    /// Sends the event a command would have sent had it not met a busy database.
    fn event(&self, conn: &Connection, scope: &Scope, kind: &str, id: &str) -> Result<(), String>;
}

impl Host for tauri::AppHandle {
    fn open(&self) -> Result<Connection, String> {
        crate::db::init_db(self)
    }

    fn scope(&self) -> Result<Scope, String> {
        super::current(self)
    }

    fn file(&self, scope: &Scope, logical: &Path) -> PathBuf {
        crate::relocation::router_from_app(self).resolve_physical_for_read(&scope.root, logical)
    }

    fn event(&self, conn: &Connection, scope: &Scope, kind: &str, id: &str) -> Result<(), String> {
        super::emit(self, conn, &scope.vault_id, kind, id)
    }

    fn announce(&self, conn: &Connection, scope: &Scope, done: &Indexed) -> Result<(), String> {
        if done.added_folders.is_some() || done.aliases_changed {
            crate::bump_dictionary_revision(self);
        }
        if let Some(added_folders) = &done.added_folders {
            let mut draft = crate::vault_tree::VaultTreeDeltaDraft::new("created");
            draft.added_notes.push(crate::vault_tree::VaultTreeDeltaNote {
                path: done.id.clone(),
                relative_path: crate::vault_tree::relative_slashes(
                    &scope.root,
                    Path::new(&done.id),
                )
                .unwrap_or_default(),
                title: done.title.clone(),
                updated_at: done.updated_at,
            });
            draft.added_folders = added_folders.clone();
            let root_key = crate::vault_tree::vault_root_key(&scope.root);
            crate::vault_tree::emit_delta_best_effort(
                self,
                Some(conn),
                &scope.root,
                &root_key,
                draft,
            );
        }
        if done.changed {
            super::emit(self, conn, &scope.vault_id, "note_changed", &done.note_id)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Indexed {
    pub id: String,
    pub note_id: String,
    pub title: String,
    pub updated_at: i64,
    /// The block index saw new text.
    pub changed: bool,
    /// Set for a note that had no row, with the folders that came with it.
    pub added_folders: Option<Vec<String>>,
    pub aliases_changed: bool,
}

fn aliases_of(conn: &Connection, id: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare_cached("SELECT alias FROM aliases WHERE note_id=?1") else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([id], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    let mut aliases: Vec<String> = rows.filter_map(Result::ok).collect();
    aliases.sort();
    aliases
}

/// The block index, note row, tags, links and mentions of the note `id` whose
/// file `physical` holds `content`, all in one transaction.
pub(crate) fn index_note(
    conn: &Connection,
    scope: &Scope,
    id: &str,
    physical: &Path,
    content: &str,
) -> Result<Indexed, String> {
    // Key through the canonical path, so writes from any alias spelling land
    // on the same block index row. The file may not be at `id` yet, during a
    // relocation.
    let canonical = crate::path_util::canonicalize_lenient(Path::new(id))?;
    if crate::path_util::relative_to(&scope.root, &canonical).is_none() {
        return Err("Note is outside the active vault".into());
    }
    let title = Path::new(id)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (mtime_ns, size_bytes) = crate::vault_tree::stat_for_path(physical);
    let parent_rel = crate::vault_tree::note_parent_rel(&scope.root, id);
    let aliases = crate::watcher::extract_aliases(content);

    // Not `begin_immediate`, which waits out an index build of any length: a
    // save must not hold the mutation lock that long.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let existed: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id=?1)",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let old_aliases = aliases_of(&tx, id);
    let (note_id, changed) = super::sync_in_tx(
        &tx,
        &scope.vault_id,
        &canonical.to_string_lossy(),
        content,
    )?;
    let _ = crate::db::upsert_note_with_stat_in_tx(
        &tx,
        id,
        &title,
        id,
        &aliases,
        mtime_ns,
        size_bytes,
        Some(&parent_rel),
    );
    let _ = crate::db::sync_note_tags_in_tx(&tx, id, content);
    let _ = crate::db::update_links_flat_in_tx(&tx, id, &crate::db::extract_applied_links(content));
    if content.len() <= crate::engine::embeddings::MAX_EMBED_CHARS {
        let _ = crate::linker::mentions::auto_link_candidates(&tx, &scope.vault_id, id, content)
            .and_then(|found| crate::db::update_backlinks_in_tx(&tx, id, &found, content));
    }
    let mut added_folders = None;
    if !existed {
        let root_key = crate::vault_tree::vault_root_key(&scope.root);
        let mut added = crate::vault_tree::ensure_folder_chain(&tx, &root_key, &parent_rel)
            .unwrap_or_default();
        added.extend(
            crate::vault_tree::adjust_folder_note_count(&tx, &root_key, &parent_rel, 1)
                .unwrap_or_default(),
        );
        added_folders = Some(added);
    }
    tx.commit().map_err(|e| e.to_string())?;

    let mut new_aliases: Vec<String> = aliases
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    new_aliases.sort();
    Ok(Indexed {
        id: id.to_string(),
        note_id,
        title,
        updated_at: mtime_ns.map(|ns| ns / 1_000_000_000).unwrap_or(0),
        changed,
        added_folders,
        aliases_changed: old_aliases != new_aliases,
    })
}

/// Indexes a note that was just written. A busy database is not an error: the
/// note is indexed later.
pub(crate) fn saved<H: Host>(
    host: &H,
    scope: &Scope,
    id: &str,
    physical: &Path,
    content: &str,
) -> Result<(), String> {
    let now = host.open().and_then(|conn| {
        conn.busy_timeout(WRITTEN_WAIT).map_err(|e| e.to_string())?;
        let done = index_note(&conn, scope, id, physical, content)?;
        host.announce(&conn, scope, &done)
    });
    or_later(host, &scope.root, id, now)
}

/// The outcome of index work for the written note `id`: a busy database turns
/// into a later run over the file, any other error stays one.
pub(crate) fn or_later<H: Host>(
    host: &H,
    root: &Path,
    id: &str,
    outcome: Result<(), String>,
) -> Result<(), String> {
    match outcome {
        Err(error) if crate::db::is_busy(&error) => {
            log::warn!("{id} is written and will be indexed when the database is free: {error}");
            note_later(host, root, id);
            Ok(())
        }
        other => other,
    }
}

/// Indexes the note `id` from its file once the database is free.
pub(crate) fn note_later<H: Host>(host: &H, root: &Path, id: &str) {
    let logical = PathBuf::from(id);
    let id = id.to_string();
    let view = host.clone();
    later(host, root, format!("note:{id}"), move |conn, scope| {
        let physical = view.file(scope, &logical);
        let content = match std::fs::read_to_string(&physical) {
            Ok(content) => content,
            // Deleted or renamed since: whoever did that keeps the index.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let done = index_note(conn, scope, &id, &physical, &content)?;
        view.announce(conn, scope, &done)
    });
}

/// Finishes the journaled operation `op`, published but not yet indexed, and
/// then sends the event `kind` about `id`.
pub(crate) fn operation_later<H: Host>(host: &H, root: &Path, op: &str, kind: &'static str, id: &str) {
    let (op, id) = (op.to_string(), id.to_string());
    let view = host.clone();
    later(host, root, format!("operation:{op}"), move |conn, scope| {
        super::operations::settle(conn, scope, &op)?;
        let _ = view.event(conn, scope, kind, &id);
        Ok(())
    });
}

/// Finishes the document import `batch`, whose notes are all written.
pub(crate) fn batch_later<H: Host>(host: &H, root: &Path, batch: &str, job: &str) {
    let (batch, job) = (batch.to_string(), job.to_string());
    let view = host.clone();
    later(host, root, format!("batch:{batch}"), move |conn, scope| {
        super::documents::settle_batch(conn, scope, &batch)?;
        let _ = view.event(conn, scope, "document_imported", &job);
        Ok(())
    });
}

/// A command that has already done its work does not fail for a busy database.
pub(crate) fn unless_busy(outcome: Result<(), String>) -> Result<(), String> {
    match outcome {
        Err(error) if crate::db::is_busy(&error) => {
            log::warn!("done, but the window was not told: {error}");
            Ok(())
        }
        other => other,
    }
}

/// Runs `work` on a thread until the database lets it through, holding the
/// mutation lock only while it runs. One run per `key` is queued at a time.
pub(crate) fn later<H: Host>(
    host: &H,
    root: &Path,
    key: String,
    mut work: impl FnMut(&Connection, &Scope) -> Result<(), String> + Send + 'static,
) {
    let fresh = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(key.clone());
    if !fresh {
        return;
    }
    let host = host.clone();
    let root = Arc::new(root.to_path_buf());
    std::thread::spawn(move || {
        let done = |key: &str| {
            if let Some(pending) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                pending.remove(key);
            }
        };
        let wanted = || {
            host.scope()
                .is_ok_and(|scope| crate::path_util::same_root(&scope.root, &root))
        };
        let result = crate::db::retry_busy(&wanted, || {
            let scope = host.scope()?;
            if !crate::path_util::same_root(&scope.root, &root) {
                return Err("The vault was closed".into());
            }
            let conn = host.open()?;
            conn.busy_timeout(LATE_WAIT).map_err(|e| e.to_string())?;
            let _saves = super::operations::lock_writable(&conn)?;
            work(&conn, &scope)?;
            // Under the lock: a save that follows queues a run of its own.
            done(&key);
            Ok(())
        });
        if let Err(error) = result {
            done(&key);
            // Opening the vault again compares every file with the index.
            crate::vault_tree::note_missed_changes(&root);
            log::error!("Later index work skipped: {error}");
        }
    });
}

#[cfg(test)]
#[path = "late_index_tests.rs"]
pub(crate) mod tests;

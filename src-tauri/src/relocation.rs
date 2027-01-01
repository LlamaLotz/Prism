//! Instant virtual vault entry relocation with a crash-safe background worker.
//!
//! `PathRouter` overlays active relocations on top of the physical filesystem so
//! reads, saves, formatting and splits at a logical destination path work
//! immediately while the filesystem move and SQLite path rewrites drain in the
//! background.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

use crate::db;
use crate::vault_tree;
use crate::vault_tree::{parent_rel_of, rel_under};

/// A folder and everything in it: `?2` the folder, `?4` it with a separator,
/// `?3` the end of that range.
///
/// The folder and its content are sought apart: `Area 2` and the like sort
/// between them, and one range over both would walk those for every page.
pub(crate) const RELOCATE_PATHS_PAGE_SQL: &str = "SELECT path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0 AND path = ?2 AND +path > ?5
     UNION ALL
     SELECT path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0
       AND path >= max(?4, ?5) AND path < ?3 AND +path > ?5
     ORDER BY path
     LIMIT 1000";
/// The same for legacy rows, which leave the range as they are moved.
pub(crate) const RELOCATE_LEGACY_PAGE_SQL: &str = "SELECT id FROM notes
     WHERE id = ?1
     UNION ALL
     SELECT id FROM notes WHERE id >= ?3 AND id < ?2
     ORDER BY id
     LIMIT 1000";

/// Notes re-keyed per hold of the mutation lock.
const RELOCATION_SLICE: usize = 25;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateVaultEntryRequest {
    pub vault_path: String,
    pub kind: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelocateVaultEntryResponse {
    pub success: bool,
    pub relocation_id: String,
    pub old_path: String,
    pub new_path: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
    pub background: bool,
    pub total_items: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultRelocationProgress {
    pub relocation_id: String,
    pub vault_path: String,
    pub kind: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
    pub state: String,
    pub moved_items: usize,
    pub total_items: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelocationRow {
    pub id: String,
    pub vault_root: String,
    pub kind: String,
    pub old_rel: String,
    pub new_rel: String,
    pub state: String,
    pub fs_done: bool,
    pub total_items: i64,
    pub moved_items: i64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRelocation {
    pub id: String,
    pub vault_root: String,
    pub kind: String,
    pub old_rel: String,
    pub new_rel: String,
    pub seq: u64,
}

/// In-memory logical path overlay for in-flight relocations.
pub struct PathRouter {
    rules: RwLock<Vec<ActiveRelocation>>,
    stripes: Vec<Mutex<()>>,
    reconciling: Mutex<HashSet<String>>,
    /// The last completed whole-vault pass per vault root.
    passes: Mutex<HashMap<String, crate::vault_tree::CompletedPass>>,
    next_seq: AtomicU64,
}

impl Default for PathRouter {
    fn default() -> Self {
        Self {
            rules: RwLock::new(Vec::new()),
            stripes: (0..64).map(|_| Mutex::new(())).collect(),
            reconciling: Mutex::new(HashSet::new()),
            passes: Default::default(),
            next_seq: AtomicU64::new(1),
        }
    }
}

fn normalize_rel(rel: &str) -> String {
    rel.trim().replace('\\', "/").trim_matches('/').to_string()
}

fn join_root(root: &Path, rel: &str) -> PathBuf {
    let rel = normalize_rel(rel);
    if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
    }
}

fn strip_rel_prefix<'a>(rel: &'a str, prefix: &str) -> Option<&'a str> {
    let rel = rel.trim_matches('/');
    let prefix = prefix.trim_matches('/');
    if prefix.is_empty() {
        return Some(rel);
    }
    if rel == prefix {
        return Some("");
    }
    if rel.len() > prefix.len()
        && rel.as_bytes()[prefix.len()] == b'/'
        && rel[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        return Some(&rel[prefix.len() + 1..]);
    }
    None
}

fn replace_rel_prefix(rel: &str, from: &str, to: &str) -> Option<String> {
    strip_rel_prefix(rel, from).map(|suffix| {
        if suffix.is_empty() {
            to.to_string()
        } else {
            format!("{}/{}", to.trim_matches('/'), suffix)
        }
    })
}

impl PathRouter {
    fn stripe_index(path: &Path) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let id = crate::path_util::path_id(path);
        if cfg!(windows) {
            id.to_lowercase().hash(&mut hasher);
        } else {
            id.hash(&mut hasher);
        }
        (hasher.finish() as usize) % 64
    }

    pub fn lock_path<'a>(&'a self, path: &Path) -> MutexGuard<'a, ()> {
        self.stripes[Self::stripe_index(path)]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn active_relocations(&self) -> Vec<ActiveRelocation> {
        self.rules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn add_rule(&self, mut rule: ActiveRelocation) {
        let mut rules = self.rules.write().unwrap_or_else(|e| e.into_inner());
        rules.retain(|r| r.id != rule.id);
        if rule.seq == 0 {
            rule.seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        }
        rule.old_rel = normalize_rel(&rule.old_rel);
        rule.new_rel = normalize_rel(&rule.new_rel);
        rules.push(rule);
    }

    pub fn remove_rule(&self, id: &str) {
        let mut rules = self.rules.write().unwrap_or_else(|e| e.into_inner());
        rules.retain(|r| r.id != id);
    }

    pub fn has_rule(&self, id: &str) -> bool {
        self.rules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|r| r.id == id)
    }

    pub fn claim_reconcile(&self, vault_root: &str) -> bool {
        self.reconciling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(vault_root.to_string())
    }

    pub fn release_reconcile(&self, vault_root: &str) {
        self.reconciling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(vault_root);
    }

    pub fn is_reconciling(&self, vault_root: &str) -> bool {
        self.reconciling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(vault_root)
    }

    pub(crate) fn record_pass(&self, vault_root: &str, pass: crate::vault_tree::CompletedPass) {
        self.passes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(vault_root.to_string(), pass);
    }

    pub(crate) fn completed_pass(&self, vault_root: &str) -> Option<crate::vault_tree::CompletedPass> {
        self.passes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(vault_root)
            .cloned()
    }

    /// Whether a move is in flight, so that paths read may be remapped.
    pub(crate) fn has_rules(&self) -> bool {
        !self.rules.read().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Maps a not-yet-updated SQLite relative path through every active rule
    /// (including chained `A -> B -> C` relocations).
    pub fn remap_logical_rel(&self, rel_path: &str) -> String {
        let mut current = normalize_rel(rel_path);
        if current.is_empty() {
            return current;
        }
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner());
        let max_steps = rules.len().saturating_add(1);
        for _ in 0..max_steps {
            let mut changed = false;
            for rule in rules.iter() {
                if let Some(next) = replace_rel_prefix(&current, &rule.old_rel, &rule.new_rel) {
                    if next != current {
                        current = next;
                        changed = true;
                        break;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        current
    }

    fn forward_chain(&self, rel: &str) -> Vec<String> {
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner());
        let mut chain = vec![normalize_rel(rel)];
        let max_steps = rules.len().saturating_add(1);
        for _ in 0..max_steps {
            let last = chain.last().cloned().unwrap_or_default();
            let mut next = last.clone();
            for rule in rules.iter() {
                if let Some(candidate) = replace_rel_prefix(&last, &rule.old_rel, &rule.new_rel) {
                    if candidate != last {
                        next = candidate;
                        break;
                    }
                }
            }
            if next == last {
                break;
            }
            chain.push(next);
        }
        chain
    }

    fn reverse_chain(&self, rel: &str) -> Vec<String> {
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner());
        let mut chain = vec![normalize_rel(rel)];
        let max_steps = rules.len().saturating_add(1);
        for _ in 0..max_steps {
            let last = chain.last().cloned().unwrap_or_default();
            let mut prev = last.clone();
            for rule in rules.iter().rev() {
                if let Some(candidate) = replace_rel_prefix(&last, &rule.new_rel, &rule.old_rel) {
                    if candidate != last {
                        prev = candidate;
                        break;
                    }
                }
            }
            if prev == last {
                break;
            }
            chain.push(prev);
        }
        chain
    }

    /// Resolves a logical path for reading: prefers the physical destination if
    /// it already exists, otherwise falls back to the old physical location.
    pub fn resolve_physical_for_read(&self, vault_root: &Path, logical_path: &Path) -> PathBuf {
        let Some(raw_rel) = vault_tree::relative_slashes(vault_root, logical_path) else {
            return logical_path.to_path_buf();
        };
        let forward = self.forward_chain(&raw_rel);
        if forward.len() == 1 && self.reverse_chain(&raw_rel).len() == 1 {
            return logical_path.to_path_buf();
        }
        // Newest logical destination first, down to the oldest source.
        let mut candidates: Vec<String> = forward.iter().rev().cloned().collect();
        for old in self.reverse_chain(&raw_rel) {
            if !candidates.iter().any(|c| c.eq_ignore_ascii_case(&old)) {
                candidates.push(old);
            }
        }
        for candidate in &candidates {
            let physical = join_root(vault_root, candidate);
            if physical.exists() {
                return physical;
            }
        }
        join_root(vault_root, forward.last().map(String::as_str).unwrap_or(&raw_rel))
    }

    /// Resolves a logical path for writing. If an in-flight folder move still
    /// leaves the source file at its old physical path, migrates it to the
    /// final destination under the per-file stripe lock so user edits always
    /// land at the new path.
    pub fn resolve_physical_for_write(&self, vault_root: &Path, logical_path: &Path) -> PathBuf {
        let Some(raw_rel) = vault_tree::relative_slashes(vault_root, logical_path) else {
            return logical_path.to_path_buf();
        };
        let forward = self.forward_chain(&raw_rel);
        let final_rel = forward.last().cloned().unwrap_or_else(|| raw_rel.clone());
        let reverse = self.reverse_chain(&raw_rel);
        if forward.len() == 1 && reverse.len() == 1 && final_rel == normalize_rel(&raw_rel) {
            return logical_path.to_path_buf();
        }
        let final_path = join_root(vault_root, &final_rel);
        let _guard = self.lock_path(&final_path);
        if final_path.exists() {
            return final_path;
        }
        // Find any older physical copy still waiting to be moved.
        let mut old_candidates: Vec<PathBuf> = forward
            .iter()
            .rev()
            .skip(1)
            .map(|rel| join_root(vault_root, rel))
            .collect();
        for old in self.reverse_chain(&raw_rel) {
            let path = join_root(vault_root, &old);
            if !old_candidates.iter().any(|p| p == &path) {
                old_candidates.push(path);
            }
        }
        for old_path in old_candidates {
            if !old_path.exists() {
                continue;
            }
            if let Some(parent) = final_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::rename(&old_path, &final_path).is_ok() {
                return final_path;
            }
            if old_path.is_file() {
                let tmp = final_path.with_file_name(format!(
                    ".{}.{}.prism-tmp",
                    final_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "note".into()),
                    uuid::Uuid::new_v4().simple()
                ));
                if fs::copy(&old_path, &tmp).is_ok() && fs::rename(&tmp, &final_path).is_ok() {
                    let _ = fs::remove_file(&old_path);
                    return final_path;
                }
                let _ = fs::remove_file(&tmp);
            }
        }
        final_path
    }

    /// Maps an input path (absolute inside the vault or relative) to its
    /// logical destination path after active relocations.
    pub fn resolve_logical_path(&self, vault_root: &Path, input: &Path) -> PathBuf {
        let rel = if input.is_absolute() {
            vault_tree::relative_slashes(vault_root, input).or_else(|| {
                vault_tree::relative_slashes_from_key(
                    &crate::path_util::path_id(vault_root),
                    &input.to_string_lossy(),
                )
            })
        } else {
            Some(normalize_rel(&input.to_string_lossy()))
        };
        match rel {
            Some(rel) => {
                let remapped = self.remap_logical_rel(&rel);
                if remapped == normalize_rel(&rel) {
                    input.to_path_buf()
                } else {
                    join_root(vault_root, &remapped)
                }
            }
            None => input.to_path_buf(),
        }
    }
}

pub fn router_from_app(app: &AppHandle) -> Arc<PathRouter> {
    app.state::<crate::knowledge::KnowledgeRuntime>()
        .path_router
        .clone()
}

/// Computes the logical destination path for an input path (absolute or
/// vault-relative) under the active relocation overlay.
pub fn logical_path_for_input(router: &PathRouter, root: &Path, input: &Path) -> PathBuf {
    if input.is_absolute() {
        router.resolve_logical_path(root, input)
    } else {
        let rel = normalize_rel(&input.to_string_lossy());
        let remapped = router.remap_logical_rel(&rel);
        join_root(root, &remapped)
    }
}

pub fn emit_progress(app: &AppHandle, progress: VaultRelocationProgress) {
    let _ = app.emit("vault-relocation-progress", progress);
}

fn progress_from_row(row: &RelocationRow, vault_path: &str) -> VaultRelocationProgress {
    VaultRelocationProgress {
        relocation_id: row.id.clone(),
        vault_path: vault_path.to_string(),
        kind: row.kind.clone(),
        old_relative_path: row.old_rel.clone(),
        new_relative_path: row.new_rel.clone(),
        state: row.state.clone(),
        moved_items: row.moved_items.max(0) as usize,
        total_items: row.total_items.max(0) as usize,
        error: row.error.clone(),
    }
}

fn save_relocation(conn: &Connection, row: &RelocationRow) -> Result<(), String> {
    conn.execute(
        "INSERT INTO vault_relocations(id, vault_root, kind, old_rel, new_rel, state, fs_done, total_items, moved_items, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
            vault_root=excluded.vault_root,
            kind=excluded.kind,
            old_rel=excluded.old_rel,
            new_rel=excluded.new_rel,
            state=excluded.state,
            fs_done=excluded.fs_done,
            total_items=excluded.total_items,
            moved_items=excluded.moved_items,
            error=excluded.error",
        params![
            row.id,
            row.vault_root,
            row.kind,
            row.old_rel,
            row.new_rel,
            row.state,
            if row.fs_done { 1i64 } else { 0i64 },
            row.total_items,
            row.moved_items,
            row.error
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn load_relocation_row(conn: &Connection, id: &str) -> Result<Option<RelocationRow>, String> {
    conn.query_row(
        "SELECT id, vault_root, kind, old_rel, new_rel, state, fs_done, total_items, moved_items, error
         FROM vault_relocations WHERE id=?1",
        params![id],
        |r| {
            Ok(RelocationRow {
                id: r.get(0)?,
                vault_root: r.get(1)?,
                kind: r.get(2)?,
                old_rel: r.get(3)?,
                new_rel: r.get(4)?,
                state: r.get(5)?,
                fs_done: r.get::<_, i64>(6)? != 0,
                total_items: r.get(7)?,
                moved_items: r.get(8)?,
                error: r.get(9)?,
            })
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// Rows that were interrupted by a crash or app restart and must resume.
pub fn pending_relocations(conn: &Connection, vault_root: &str) -> Result<Vec<RelocationRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, vault_root, kind, old_rel, new_rel, state, fs_done, total_items, moved_items, error
             FROM vault_relocations
             WHERE vault_root=?1 AND state NOT IN ('done','failed')
             ORDER BY created_at ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![vault_root], |r| {
            Ok(RelocationRow {
                id: r.get(0)?,
                vault_root: r.get(1)?,
                kind: r.get(2)?,
                old_rel: r.get(3)?,
                new_rel: r.get(4)?,
                state: r.get(5)?,
                fs_done: r.get::<_, i64>(6)? != 0,
                total_items: r.get(7)?,
                moved_items: r.get(8)?,
                error: r.get(9)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// Registers router rules for pending rows and spawns worker threads to finish
/// interrupted relocations after a crash or app restart.
pub fn recover_pending(
    app: &AppHandle,
    conn: &Connection,
    scope: &crate::knowledge::Scope,
) -> Result<usize, String> {
    let root_key = vault_tree::vault_root_key(&scope.root);
    let rows = pending_relocations(conn, &root_key)?;
    let count = rows.len();
    let router = router_from_app(app);
    for row in rows {
        if !router.has_rule(&row.id) {
            let seq = router
                .active_relocations()
                .iter()
                .map(|r| r.seq)
                .max()
                .unwrap_or(0)
                + 1;
            router.add_rule(ActiveRelocation {
                id: row.id.clone(),
                vault_root: row.vault_root.clone(),
                kind: row.kind.clone(),
                old_rel: row.old_rel.clone(),
                new_rel: row.new_rel.clone(),
                seq,
            });
        }
        let app_clone = app.clone();
        let scope_clone = scope.clone();
        let row_clone = row.clone();
        let router_clone = router.clone();
        std::thread::spawn(move || {
            let Ok(conn) = db::init_db(&app_clone) else {
                return;
            };
            let emit_app = app_clone.clone();
            let emit = move |progress: VaultRelocationProgress| emit_progress(&emit_app, progress);
            let failed = run_relocation_job(
                &conn,
                &scope_clone.vault_id,
                &scope_clone.root,
                &router_clone,
                row_clone.clone(),
                &emit,
            )
            .is_err();
            if failed {
                report_failed_relocation(&app_clone, &conn, &scope_clone.root, &row_clone);
            }
        });
    }
    Ok(count)
}

static WORKER_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
struct RelocationUpdate {
    old_abs: String,
    new_abs: String,
    new_parent: String,
    new_title: Option<String>,
}

fn relocation_table_has_column(conn: &Connection, table: &str, column: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        params![table, column],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// Removes leftover rows keyed to a relocation destination path that does not
/// belong to a live note, so moving source rows there cannot hit stale unique
/// keys (tags, edges, backlinks, provenance, deleted knowledge ghosts).
fn clear_stale_relocation_destinations(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS _reloc_dead(new TEXT PRIMARY KEY);
         DELETE FROM _reloc_dead;
         INSERT OR IGNORE INTO _reloc_dead(new)
           SELECT DISTINCT new FROM _reloc_map
           WHERE NOT EXISTS (SELECT 1 FROM notes WHERE id = new OR path = new)
             AND NOT EXISTS (
               SELECT 1 FROM knowledge_notes k
               WHERE k.path = new AND k.deleted = 0
             );",
    )
    .map_err(|e| e.to_string())?;
    for (table, column) in [
        ("aliases", "note_id"),
        ("tags", "note_id"),
        ("embeddings", "note_id"),
        ("block_embeddings", "note_id"),
        ("note_embeddings", "note_id"),
        ("block_vectors_i8", "note_id"),
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("links", "source"),
        ("links", "target"),
        ("resolved_graph_edges", "source"),
        ("resolved_graph_edges", "target"),
        ("denied_links", "note_path"),
        ("note_history_deltas", "note_path"),
        ("note_history_base", "note_path"),
        ("knowledge_embedding_provenance", "path"),
        ("document_outputs", "path"),
    ] {
        if !relocation_table_has_column(conn, table, column) {
            continue;
        }
        conn.execute(
            &format!(
                "DELETE FROM {table}
                 WHERE {column} IN (SELECT new FROM _reloc_dead)"
            ),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    clear_stale_knowledge_destinations(conn)
}

/// The same for the knowledge rows, which go by note id and by rowid. Nearly
/// always there is nothing to do, and nothing here may look at more than the
/// rows of the destinations: the search index and the link table hold rows for
/// every note of the vault.
fn clear_stale_knowledge_destinations(conn: &Connection) -> Result<(), String> {
    let dead = |sql: &str| -> Result<Vec<(String, String)>, String> {
        let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    };
    // A link holds its text, not a path: this removes only the links that were
    // written with the whole path of a destination.
    for (path, _) in dead("SELECT new, new FROM _reloc_dead")? {
        crate::knowledge::delete_edges_targeting(conn, &path)?;
    }
    // Rows of deleted notes; their UNIQUE path would block the move.
    let ghosts = dead(
        "SELECT k.id, k.path FROM _reloc_dead d
         CROSS JOIN knowledge_notes k ON k.path = d.new AND k.deleted<>0",
    )?;
    for (id, path) in ghosts {
        crate::knowledge::delete_note_fts_rows(conn, &id)?;
        crate::knowledge::delete_note_edges(conn, &id, &path)?;
        for sql in [
            "DELETE FROM knowledge_chunk_blocks WHERE note_id=?1",
            "DELETE FROM knowledge_blocks WHERE note_id=?1",
            "DELETE FROM knowledge_notes WHERE id=?1",
        ] {
            conn.prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute([&id]))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn apply_relocation_updates_in_tx(
    conn: &Connection,
    updates: &[RelocationUpdate],
) -> Result<(), String> {
    if updates.is_empty() {
        return Ok(());
    }
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS _reloc_map(
            old TEXT PRIMARY KEY,
            new TEXT NOT NULL,
            new_parent TEXT NOT NULL,
            new_title TEXT
        ); DELETE FROM _reloc_map;",
    )
    .map_err(|e| e.to_string())?;
    {
        let mut insert = conn
            .prepare("INSERT OR REPLACE INTO _reloc_map(old,new,new_parent,new_title) VALUES (?1,?2,?3,?4)")
            .map_err(|e| e.to_string())?;
        for update in updates {
            insert
                .execute(params![
                    update.old_abs,
                    update.new_abs,
                    update.new_parent,
                    update.new_title
                ])
                .map_err(|e| e.to_string())?;
        }
    }
    // Before any search rows are written, so that nothing is flushed for it.
    crate::topics::mark_selected(
        conn,
        "SELECT old FROM _reloc_map UNION SELECT new FROM _reloc_map",
        [],
    );
    clear_stale_relocation_destinations(conn)?;
    // A move is a change readers of derived data must see: stamp the moved
    // notes and advance the revision of their vaults.
    let vaults: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT vault_id FROM knowledge_notes
                 WHERE path IN (SELECT old FROM _reloc_map)",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    for vault_id in &vaults {
        crate::knowledge::bump_vault_revision(conn, vault_id)?;
    }
    conn.execute(
        "UPDATE knowledge_notes SET revision=revision+1,updated_at=unixepoch()
         WHERE path IN (SELECT old FROM _reloc_map)",
        [],
    )
    .map_err(|e| e.to_string())?;
    // Update title/parent columns while rows still carry their old paths.
    conn.execute(
        "UPDATE notes SET
            parent_rel = COALESCE((SELECT new_parent FROM _reloc_map WHERE old = notes.id), parent_rel),
            title = COALESCE((SELECT new_title FROM _reloc_map WHERE old = notes.id), title)
         WHERE id IN (SELECT old FROM _reloc_map)",
        [],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE knowledge_notes SET
            parent_rel = COALESCE((SELECT new_parent FROM _reloc_map WHERE old = knowledge_notes.path), parent_rel),
            title = COALESCE((SELECT new_title FROM _reloc_map WHERE old = knowledge_notes.path), title)
         WHERE path IN (SELECT old FROM _reloc_map)",
        [],
    )
    .map_err(|e| e.to_string())?;

    let tables: &[(&str, &str)] = &[
        ("aliases", "note_id"),
        ("backlinks", "source_path"),
        ("backlinks", "target_path"),
        ("links", "source"),
        ("links", "target"),
        ("resolved_graph_edges", "source"),
        ("resolved_graph_edges", "target"),
        ("embeddings", "note_id"),
        ("block_embeddings", "note_id"),
        ("note_embeddings", "note_id"),
        ("block_vectors_i8", "note_id"),
        ("tags", "note_id"),
        ("denied_links", "note_path"),
        ("note_history_deltas", "note_path"),
        ("note_history_base", "note_path"),
        ("knowledge_embedding_provenance", "path"),
        ("knowledge_notes", "path"),
        ("notes", "id"),
        ("notes", "path"),
    ];
    for (table, col) in tables {
        // Minimal/legacy schemas may lack an optional table or column; skip
        // those explicitly, but never swallow an actual UPDATE failure.
        let has_column: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                params![table, col],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !has_column {
            continue;
        }
        let sql = format!(
            "UPDATE {table} SET {col} = (SELECT new FROM _reloc_map WHERE old = {table}.{col})
             WHERE {col} IN (SELECT old FROM _reloc_map)"
        );
        conn.execute(&sql, []).map_err(|e| e.to_string())?;
    }
    db::note_graph_changed();
    Ok(())
}

#[cfg(test)]
fn apply_note_relocation_immediate(
    conn: &Connection,
    vault_root_key: &str,
    vault_root: &Path,
    old_rel: &str,
    new_rel: &str,
    old_abs: &Path,
    new_abs: &Path,
) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;
    apply_note_relocation(&tx, vault_root_key, vault_root, old_rel, new_rel, old_abs, new_abs)?;
    tx.commit().map_err(|e| e.to_string())
}

/// Moves one note's rows. The caller holds the transaction.
fn apply_note_relocation(
    conn: &Connection,
    vault_root_key: &str,
    vault_root: &Path,
    old_rel: &str,
    new_rel: &str,
    old_abs: &Path,
    new_abs: &Path,
) -> Result<(), String> {
    let old_key = crate::path_util::path_id(old_abs);
    let new_key = crate::path_util::path_id(new_abs);
    let new_parent = parent_rel_of(new_rel);
    let old_parent = parent_rel_of(old_rel);
    let old_stem = Path::new(old_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let new_stem = Path::new(new_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let new_title = (old_stem != new_stem).then_some(new_stem);
    apply_relocation_updates_in_tx(
        conn,
        &[RelocationUpdate {
            old_abs: old_key,
            new_abs: new_key,
            new_parent: new_parent.clone(),
            new_title,
        }],
    )?;
    if old_parent != new_parent {
        vault_tree::adjust_folder_note_count(conn, vault_root_key, &old_parent, -1)?;
        vault_tree::adjust_folder_note_count(conn, vault_root_key, &new_parent, 1)?;
    } else {
        vault_tree::ensure_folder_chain(conn, vault_root_key, &new_parent)?;
    }
    let _ = vault_root;
    Ok(())
}

/// Rewrites incoming wikilinks in a note body for a folder/note relocation.
pub fn rewrite_wikilinks(
    content: &str,
    kind: &str,
    old_rel: &str,
    new_rel: &str,
    old_stem: &str,
    new_stem: &str,
) -> String {
    rewrite_wikilinks_matching(content, kind, old_rel, new_rel, old_stem, new_stem, |_| true)
}

/// Like `rewrite_wikilinks` but only rewrites links whose raw target satisfies
/// `allow` (used to keep duplicate-title links that resolve elsewhere intact).
pub(crate) fn rewrite_wikilinks_matching(
    content: &str,
    kind: &str,
    old_rel: &str,
    new_rel: &str,
    old_stem: &str,
    new_stem: &str,
    mut allow: impl FnMut(&str) -> bool,
) -> String {
    let old_rel = normalize_rel(old_rel);
    let new_rel = normalize_rel(new_rel);
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0usize;
    while let Some(offset) = content[cursor..].find("[[") {
        let start = cursor + offset;
        let Some(close) = content[start + 2..].find("]]") else {
            break;
        };
        let end = start + 2 + close;
        out.push_str(&content[cursor..start]);
        let inner = &content[start + 2..end];
        let (before_alias, alias_part) = match inner.find('|') {
            Some(pos) => (&inner[..pos], &inner[pos..]),
            None => (inner, ""),
        };
        let (target_part, anchor_part) = match before_alias.find('#') {
            Some(pos) => (&before_alias[..pos], &before_alias[pos..]),
            None => (before_alias, ""),
        };
        let trimmed = target_part.trim();
        let normalized = trimmed.replace('\\', "/");
        let leading_dot = normalized.strip_prefix("./").unwrap_or(&normalized);
        let target_original = leading_dot.trim_matches('/');
        let target_lower = target_original.to_lowercase();
        let mut new_target: Option<String> = None;
        if allow(target_original) {
            if kind == "folder" {
                if let Some(suffix) = strip_rel_prefix(target_original, &old_rel) {
                    let rebuilt = if suffix.is_empty() {
                        new_rel.clone()
                    } else {
                        format!("{}/{}", new_rel, suffix)
                    };
                    new_target = Some(rebuilt);
                }
            } else {
                let old_without_ext = old_rel
                    .strip_suffix(".md")
                    .or_else(|| old_rel.strip_suffix(".markdown"))
                    .unwrap_or(&old_rel);
                let new_without_ext = new_rel
                    .strip_suffix(".md")
                    .or_else(|| new_rel.strip_suffix(".markdown"))
                    .unwrap_or(&new_rel);
                if target_lower == old_rel.to_lowercase()
                    || target_lower == old_without_ext.to_lowercase()
                {
                    let had_ext = target_lower.ends_with(".md")
                        || target_lower.ends_with(".markdown");
                    new_target = Some(if had_ext {
                        if new_rel.to_lowercase().ends_with(".md") {
                            new_rel.clone()
                        } else {
                            format!("{new_rel}.md")
                        }
                    } else {
                        new_without_ext.to_string()
                    });
                } else if !old_stem.is_empty()
                    && old_stem.to_lowercase() != new_stem.to_lowercase()
                    && target_lower == old_stem.to_lowercase()
                {
                    new_target = Some(new_stem.to_string());
                } else if target_lower != new_without_ext.to_lowercase()
                    && target_lower != new_rel.to_lowercase()
                {
                    // Path-qualified links whose target sits inside the moved
                    // folder should follow the folder prefix as well.
                    if let Some(suffix) = strip_rel_prefix(target_original, &old_rel) {
                        new_target = Some(if suffix.is_empty() {
                            new_rel.clone()
                        } else {
                            format!("{}/{}", new_rel, suffix)
                        });
                    }
                }
            }
        }
        if let Some(replacement) = new_target {
            out.push_str("[[");
            out.push_str(&replacement);
            out.push_str(anchor_part);
            out.push_str(alias_part);
            out.push_str("]]");
        } else {
            out.push_str(&content[start..end + 2]);
        }
        cursor = end + 2;
    }
    out.push_str(&content[cursor..]);
    out
}

/// How long a move waits, from the first refusal, for another program to let a
/// file go.
const IN_USE_WAIT: Duration = Duration::from_secs(4);

/// Windows' access denied, sharing violation and lock violation: what a file
/// that another program has open gives.
fn in_use(error: &std::io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

/// The wait of one job, shared by all its files: many held files must not add
/// up to many waits.
#[derive(Default)]
struct Patience(Option<std::time::Instant>);

impl Patience {
    fn retry<T>(&mut self, mut action: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
        loop {
            match action() {
                Err(error)
                    if in_use(&error)
                        && self
                            .0
                            .get_or_insert_with(std::time::Instant::now)
                            .elapsed()
                            < IN_USE_WAIT =>
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                result => return result,
            }
        }
    }
}

/// Renames to another letter case, which needs a step in between where both
/// spellings name one file.
fn case_rename(old: &Path, new: &Path) -> std::io::Result<()> {
    let tmp = new.with_file_name(format!(
        ".{}.{}.prism-rename",
        new.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "note".into()),
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(old, &tmp)?;
    fs::rename(&tmp, new).inspect_err(|_| {
        let _ = fs::rename(&tmp, old);
    })
}

/// Moves one file. On an error it is still whole where it was.
fn move_file_fallback(
    old_file: &Path,
    new_file: &Path,
    router: &PathRouter,
    patience: &mut Patience,
) -> std::io::Result<bool> {
    let _guard = router.lock_path(new_file);
    if new_file.exists() {
        // A run that stopped between its copy and its delete. Anything else
        // that is there is somebody's file, and both stay.
        if old_file.exists() && fs::read(old_file)? == fs::read(new_file)? {
            patience.retry(|| fs::remove_file(old_file))?;
        }
        return Ok(false);
    }
    if !old_file.exists() {
        return Ok(false);
    }
    if let Some(parent) = new_file.parent() {
        fs::create_dir_all(parent)?;
    }
    if patience.retry(|| fs::rename(old_file, new_file)).is_ok() {
        return Ok(true);
    }
    let tmp = new_file.with_file_name(format!(
        ".{}.{}.prism-tmp",
        new_file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "note".into()),
        uuid::Uuid::new_v4().simple()
    ));
    let copied = patience
        .retry(|| fs::copy(old_file, &tmp))
        .and_then(|_| fs::rename(&tmp, new_file));
    if let Err(error) = copied {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = patience.retry(|| fs::remove_file(old_file)) {
        // Held by a program that lets it be read only: the copy goes again.
        let _ = fs::remove_file(new_file);
        return Err(error);
    }
    Ok(true)
}

fn move_tree_fallback(
    old_abs: &Path,
    new_abs: &Path,
    router: &PathRouter,
    patience: &mut Patience,
    total: i64,
    moved_so_far: &mut i64,
    progress: &mut impl FnMut(i64),
) -> Result<(), String> {
    if old_abs.is_file() {
        if move_file_fallback(old_abs, new_abs, router, patience).map_err(|e| e.to_string())? {
            *moved_so_far = (*moved_so_far + 1).min(total.max(1));
            progress(*moved_so_far);
        }
        return Ok(());
    }
    if !old_abs.is_dir() {
        if new_abs.exists() {
            return Ok(());
        }
        return Err(format!("Source not found: {}", old_abs.display()));
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut moved = 0usize;
    for entry in walkdir::WalkDir::new(old_abs)
        .into_iter()
        .filter_map(Result::ok)
    {
        let path = entry.path().to_path_buf();
        let Ok(suffix) = path.strip_prefix(old_abs) else {
            continue;
        };
        let target = if suffix.as_os_str().is_empty() {
            new_abs.to_path_buf()
        } else {
            new_abs.join(suffix)
        };
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            dirs.push(path);
            continue;
        }
        if entry.file_type().is_file() {
            if move_file_fallback(&path, &target, router, patience)
                .map_err(|e| e.to_string())?
            {
                *moved_so_far = (*moved_so_far + 1).min(total.max(1));
                moved += 1;
                if moved % 250 == 0 {
                    progress(*moved_so_far);
                }
            }
        }
    }
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        let _ = fs::remove_dir(&dir);
    }
    let _ = fs::remove_dir(old_abs);
    progress(*moved_so_far);
    Ok(())
}

fn collect_rewrite_sources(
    conn: &Connection,
    vault_id: &str,
    row: &RelocationRow,
) -> Result<Vec<String>, String> {
    let old_rel = normalize_rel(&row.old_rel);
    let new_rel = normalize_rel(&row.new_rel);
    let old_stem = Path::new(&old_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let new_stem = Path::new(&new_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut exact_targets: Vec<String> = Vec::new();
    let mut prefix_range: Option<(String, String)> = None;
    if row.kind == "folder" {
        exact_targets.push(old_rel.clone());
        let lower = format!("{}/", old_rel.to_ascii_lowercase());
        let upper = vault_tree::prefix_upper_bound(&lower);
        prefix_range = Some((lower, upper));
    } else {
        exact_targets.push(old_rel.clone());
        let no_ext = old_rel
            .strip_suffix(".md")
            .or_else(|| old_rel.strip_suffix(".markdown"))
            .unwrap_or(&old_rel)
            .to_string();
        exact_targets.push(no_ext);
        exact_targets.push(format!("{old_rel}.md"));
        if old_stem.to_lowercase() != new_stem.to_lowercase() && !old_stem.is_empty() {
            exact_targets.push(old_stem);
        }
    }
    exact_targets.retain(|t| !t.is_empty());
    exact_targets.sort_by_key(|t| t.to_ascii_lowercase());
    exact_targets.dedup_by_key(|t| t.to_ascii_lowercase());

    // `CROSS JOIN` below: the links to a name are few, the notes of a vault are
    // not, and SQLite would otherwise start from the notes.
    let mut sources: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |path: String| {
        if !path.is_empty() && seen.insert(path.clone()) {
            sources.push(path);
        }
    };
    let has_knowledge = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_notes')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if has_knowledge {
        for target in &exact_targets {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT n.path
                     FROM knowledge_edges e
                     CROSS JOIN knowledge_notes n ON n.id = e.source
                     WHERE n.vault_id=?1 AND n.deleted=0
                       AND e.target_ref COLLATE NOCASE = ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![vault_id, target], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
        if let Some((lower, upper)) = prefix_range.as_ref() {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT n.path
                     FROM knowledge_edges e
                     CROSS JOIN knowledge_notes n ON n.id = e.source
                     WHERE n.vault_id=?1 AND n.deleted=0
                       AND e.target_ref COLLATE NOCASE >= ?2
                       AND e.target_ref COLLATE NOCASE < ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![vault_id, lower, upper], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
    }
    let has_links = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='links')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if has_links {
        let has_notes = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes')",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false);
        let exact_sql = if has_notes {
            "SELECT DISTINCT COALESCE(n.path, l.source)
             FROM links l LEFT JOIN notes n ON n.id = l.source
             WHERE l.target COLLATE NOCASE = ?1"
        } else {
            "SELECT DISTINCT l.source FROM links l
             WHERE l.target COLLATE NOCASE = ?1"
        };
        for target in &exact_targets {
            let mut stmt = conn.prepare(exact_sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![target], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
        if let Some((lower, upper)) = prefix_range.as_ref() {
            let prefix_sql = if has_notes {
                "SELECT DISTINCT COALESCE(n.path, l.source)
                 FROM links l LEFT JOIN notes n ON n.id = l.source
                 WHERE l.target COLLATE NOCASE >= ?1
                   AND l.target COLLATE NOCASE < ?2"
            } else {
                "SELECT DISTINCT l.source FROM links l
                 WHERE l.target COLLATE NOCASE >= ?1
                   AND l.target COLLATE NOCASE < ?2"
            };
            let mut stmt = conn.prepare(prefix_sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![lower, upper], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                push(row.map_err(|e| e.to_string())?);
            }
        }
    }
    Ok(sources)
}

fn rewrite_phase(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: &PathRouter,
    row: &mut RelocationRow,
    emit: &mut impl FnMut(&RelocationRow),
) -> Result<(), String> {
    let sources = collect_rewrite_sources(conn, vault_id, row)?;
    let old_rel = normalize_rel(&row.old_rel);
    let new_rel = normalize_rel(&row.new_rel);
    let old_stem = Path::new(&old_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let new_stem = Path::new(&new_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for chunk in sources.chunks(200) {
        for source in chunk {
            let logical = PathBuf::from(source);
            let physical = router.resolve_physical_for_read(vault_root, &logical);
            let Ok(content) = fs::read_to_string(&physical) else {
                continue;
            };
            let updated = rewrite_wikilinks(
                &content,
                &row.kind,
                &old_rel,
                &new_rel,
                &old_stem,
                &new_stem,
            );
            if updated == content {
                continue;
            }
            crate::engine::indexer::suppress_self_write(&physical, crate::engine::indexer::SELF_WRITE_MASK_MS);
            crate::engine::indexer::suppress_self_write(&logical, crate::engine::indexer::SELF_WRITE_MASK_MS);
            crate::atomic_write_note_file(&physical, &updated)?;
            // Refresh derived link state for the rewritten source note.
            let tx = db::begin_immediate(conn)?;
            let path_id = crate::path_util::path_id(&logical);
            let title = Path::new(&path_id)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let aliases = crate::watcher::extract_aliases(&updated);
            let _ = crate::knowledge::sync_in_tx(&tx, vault_id, &path_id, &updated);
            let _ = db::upsert_note_with_stat_in_tx(
                &tx, &path_id, &title, &path_id, &aliases, None, None, None,
            );
            let _ = db::update_links_flat_in_tx(
                &tx,
                &path_id,
                &db::extract_applied_links(&updated),
            );
            tx.commit().map_err(|e| e.to_string())?;
        }
        let _ = save_relocation(conn, row);
        emit(row);
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Core relocation worker. Safe to call directly from tests and recovery.
pub fn run_relocation_job(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: &PathRouter,
    mut row: RelocationRow,
    emit: &dyn Fn(VaultRelocationProgress),
) -> Result<(), String> {
    // The watcher leaves both places alone until the job has ended, however it
    // ends; what others did there meanwhile is compared with the index then.
    let _mask = crate::engine::indexer::hold_mask(&[
        join_root(vault_root, &row.old_rel),
        join_root(vault_root, &row.new_rel),
    ]);
    let _worker_guard = WORKER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let vault_path = vault_tree::normalized_abs(vault_root);
    let emit_fn = |row: &RelocationRow| {
        emit(progress_from_row(row, &vault_path));
    };
    // A move that failed earlier and whose rows were not all put right yet.
    let unrepaired = row.state == REPAIRING;
    // Every step looks at what is already done, so a busy database only means
    // another run of the closure.
    let job = || -> Result<(), String> {
        let old_abs = join_root(vault_root, &row.old_rel);
        let new_abs = join_root(vault_root, &row.new_rel);
        let old_key = crate::path_util::path_id(&old_abs);
        let new_key = crate::path_util::path_id(&new_abs);

        // Ensure the folder tree summary was moved (covers crash between
        // recording the row and applying the synchronous summary update).
        if row.kind == "folder" && row.old_rel != row.new_rel {
            let old_exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1 AND rel_path=?2)",
                    params![row.vault_root, row.old_rel],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            let new_exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1 AND rel_path=?2)",
                    params![row.vault_root, row.new_rel],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if old_exists && !new_exists {
                let tx = db::begin_immediate(conn)?;
                vault_tree::move_folder_rows(&tx, &row.vault_root, &row.old_rel, &row.new_rel)?;
                tx.commit().map_err(|e| e.to_string())?;
            }
        }

        // ---- Phase 1: filesystem move ----
        if !row.fs_done {
            row.state = "moving_fs".into();
            row.error = None;
            save_relocation(conn, &row)?;
            emit_fn(&row);
            if let Some(parent) = new_abs.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let case_only = crate::path_util::compare_key(&old_key)
                == crate::path_util::compare_key(&new_key)
                && old_key != new_key;
            let mut patience = Patience::default();
            // Whether the files still have to be moved one by one.
            let mut one_by_one = false;
            if case_only && old_abs.exists() {
                // Never one by one: every file is already "at" its new path.
                patience
                    .retry(|| case_rename(&old_abs, &new_abs))
                    .map_err(|e| e.to_string())?;
            } else if old_abs.exists() && !new_abs.exists() {
                match patience.retry(|| fs::rename(&old_abs, &new_abs)) {
                    Ok(()) => {}
                    // Moving the others would leave a folder in two places.
                    Err(error) if in_use(&error) => return Err(error.to_string()),
                    Err(_) => one_by_one = true,
                }
            } else if old_abs.exists() {
                one_by_one = true;
            } else if !new_abs.exists() {
                return Err(format!("Source not found: {}", old_abs.display()));
            }
            if one_by_one {
                let mut moved_so_far = row.moved_items.max(0);
                let total_items = row.total_items;
                let mut emit_progress = |moved: i64| {
                    row.moved_items = moved;
                    let _ = save_relocation(conn, &row);
                    emit_fn(&row);
                };
                move_tree_fallback(
                    &old_abs,
                    &new_abs,
                    router,
                    &mut patience,
                    total_items,
                    &mut moved_so_far,
                    &mut emit_progress,
                )?;
            }
            row.fs_done = true;
            save_relocation(conn, &row)?;
        }

        // ---- Phase 2: chunked SQLite path-keyed updates ----
        row.state = "updating_index".into();
        row.error = None;
        save_relocation(conn, &row)?;
        emit_fn(&row);

        let sep = if old_key.contains('\\') { '\\' } else { '/' };
        let old_prefix = format!("{old_key}{sep}");
        let old_prefix_upper = vault_tree::prefix_upper_bound(&old_prefix);
        let new_prefix = format!("{new_key}{sep}");
        let folder_kind = row.kind == "folder";
        let mut last_path = String::new();
        let mut moved_count = row.moved_items.max(0);
        loop {
            let chunk: Vec<String> = {
                if folder_kind {
                    let mut stmt = conn
                        .prepare(RELOCATE_PATHS_PAGE_SQL)
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(
                            params![
                                vault_id,
                                old_key,
                                old_prefix_upper,
                                old_prefix,
                                last_path
                            ],
                            |r| r.get::<_, String>(0),
                        )
                        .map_err(|e| e.to_string())?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?
                } else {
                    let mut stmt = conn
                        .prepare(
                            "SELECT path FROM knowledge_notes
                             WHERE vault_id=?1 AND deleted=0 AND path = ?2
                               AND path > ?3
                             ORDER BY path
                             LIMIT 1000",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(params![vault_id, old_key, last_path], |r| {
                            r.get::<_, String>(0)
                        })
                        .map_err(|e| e.to_string())?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?
                }
            };
            if chunk.is_empty() {
                break;
            }
            last_path = chunk.last().cloned().unwrap_or_default();
            let mut updates = Vec::with_capacity(chunk.len());
            for old_path in &chunk {
                let new_path = if old_path == &old_key {
                    new_key.clone()
                } else if folder_kind && old_path.starts_with(&old_prefix) {
                    format!("{new_prefix}{}", &old_path[old_prefix.len()..])
                } else {
                    continue;
                };
                let new_rel = vault_tree::relative_slashes(vault_root, Path::new(&new_path))
                    .or_else(|| {
                        let suffix = new_path.strip_prefix(&new_prefix).unwrap_or("");
                        if suffix.is_empty() {
                            Some(row.new_rel.clone())
                        } else {
                            Some(format!("{}/{}", row.new_rel.trim_matches('/'), suffix.replace('\\', "/")))
                        }
                    })
                    .unwrap_or_else(|| row.new_rel.clone());
                let new_parent = parent_rel_of(&new_rel);
                let new_title = if row.kind == "note" {
                    let old_stem = Path::new(old_path)
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let new_stem = Path::new(&new_path)
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    (old_stem != new_stem).then_some(new_stem)
                } else {
                    None
                };
                updates.push(RelocationUpdate {
                    old_abs: old_path.clone(),
                    new_abs: new_path,
                    new_parent,
                    new_title,
                });
            }
            for slice in updates.chunks(RELOCATION_SLICE) {
                let _mutation = crate::knowledge::operations::lock_writable(conn)?;
                // Takes the write lock at once: a transaction that reads first
                // fails instead of waiting when someone else writes meanwhile.
                let tx = db::begin_immediate(conn)?;
                tx.execute_batch("PRAGMA defer_foreign_keys=ON")
                    .map_err(|e| e.to_string())?;
                apply_relocation_updates_in_tx(&tx, slice)?;
                moved_count = moved_count
                    .saturating_add(slice.len() as i64)
                    .min(row.total_items.max(1));
                row.moved_items = moved_count;
                save_relocation(&tx, &row)?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            emit_fn(&row);
            std::thread::sleep(Duration::from_millis(1));
        }
        // Legacy `notes` rows may exist without a matching knowledge row.
        if folder_kind {
            loop {
                let rows: Vec<String> = {
                    let mut stmt = conn
                        .prepare(RELOCATE_LEGACY_PAGE_SQL)
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(
                            params![old_key, old_prefix_upper, old_prefix],
                            |r| r.get::<_, String>(0),
                        )
                        .map_err(|e| e.to_string())?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?
                };
                if rows.is_empty() {
                    break;
                }
                let updates: Vec<RelocationUpdate> = rows
                    .into_iter()
                    .map(|old_path| {
                        let new_path = if old_path == old_key {
                            new_key.clone()
                        } else {
                            format!("{new_prefix}{}", &old_path[old_prefix.len()..])
                        };
                        let new_rel = vault_tree::relative_slashes(vault_root, Path::new(&new_path))
                            .unwrap_or_else(|| row.new_rel.clone());
                        RelocationUpdate {
                            old_abs: old_path,
                            new_abs: new_path,
                            new_parent: parent_rel_of(&new_rel),
                            new_title: None,
                        }
                    })
                    .collect();
                for slice in updates.chunks(RELOCATION_SLICE) {
                    let _mutation = crate::knowledge::operations::lock_writable(conn)?;
                    let tx = db::begin_immediate(conn)?;
                    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
                        .map_err(|e| e.to_string())?;
                    apply_relocation_updates_in_tx(&tx, slice)?;
                    tx.commit().map_err(|e| e.to_string())?;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        // ---- Phase 3: incoming wikilink rewrites ----
        row.state = "rewriting_links".into();
        save_relocation(conn, &row)?;
        emit_fn(&row);
        rewrite_phase(conn, vault_id, vault_root, router, &mut row, &mut |r| emit_fn(r))?;

        row.state = "done".into();
        row.fs_done = true;
        row.moved_items = row.total_items.max(1);
        row.error = None;
        save_relocation(conn, &row)?;
        router.remove_rule(&row.id);
        emit_fn(&row);
        Ok(())
    };
    let result = if unrepaired {
        Err(row.error.clone().unwrap_or_else(|| "The move failed".into()))
    } else {
        db::retry_busy(&|| true, job)
    };
    if result.is_err() {
        // The disk may have changed without the index following.
        vault_tree::note_missed_changes(vault_root);
    }

    if let Err(error) = result {
        // Written down first: should the app stop now, the next opening of the
        // vault finds it, and until then no index pass touches either place.
        row.state = REPAIRING.into();
        row.error = Some(error.clone());
        let _ = db::retry_busy(&|| true, || save_relocation(conn, &row));
        // The rows follow the files while the mask is still on.
        match db::retry_busy(&|| true, || repair_failed(conn, vault_id, vault_root, &row)) {
            Ok(()) => {
                row.state = "failed".into();
                let _ = db::retry_busy(&|| true, || save_relocation(conn, &row));
            }
            Err(repair) => log::error!("Rows of a failed move were not put right: {repair}"),
        }
        router.remove_rule(&row.id);
        row.state = "failed".into();
        emit_fn(&row);
        return Err(error);
    }
    Ok(())
}

/// The stored state of a failed move until its rows agree with the disk.
const REPAIRING: &str = "repairing";

/// The places of moves that have not ended, as row ids. Their rows and files
/// need not agree yet, so index passes leave both alone.
pub(crate) fn unsettled_places(conn: &Connection, root: &Path) -> Vec<String> {
    let rows = pending_relocations(conn, &vault_tree::vault_root_key(root)).unwrap_or_default();
    rows.iter()
        .flat_map(|row| [&row.old_rel, &row.new_rel])
        .map(|rel| crate::path_util::path_id(&join_root(root, rel)))
        .collect()
}

/// Whether something is at `path` under exactly this spelling.
pub(crate) fn on_disk(root: &Path, path: &Path) -> bool {
    !matches!(
        fs::symlink_metadata(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) && crate::engine::indexer::spelled_on_disk(root, path).is_none()
}

const REPAIR_NOTES_PAGE_SQL: &str = "SELECT id FROM notes
     WHERE id = ?1 AND +id > ?4
     UNION ALL
     SELECT id FROM notes WHERE id >= max(?3, ?4) AND id < ?2 AND +id > ?4
     ORDER BY id
     LIMIT 1000";

/// Gives each row of a failed move the path its file is at. A row whose file is
/// at both places, or at neither, stays as it is; nothing is deleted. No file
/// is read.
fn repair_failed(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    row: &RelocationRow,
) -> Result<(), String> {
    let old_abs = join_root(root, &row.old_rel);
    let new_abs = join_root(root, &row.new_rel);
    let old_key = crate::path_util::path_id(&old_abs);
    let new_key = crate::path_util::path_id(&new_abs);
    // Back to the old place first, where the rows that never left are.
    repair_rows(conn, vault_id, root, row, &new_key, &old_key)?;
    repair_rows(conn, vault_id, root, row, &old_key, &new_key)?;
    if row.kind == "folder" && (old_abs.exists() || new_abs.exists()) {
        let case_only = old_key != new_key
            && crate::path_util::compare_key(&old_key) == crate::path_util::compare_key(&new_key);
        // Folders made for files that then did not move.
        if !case_only && old_abs.exists() {
            for entry in walkdir::WalkDir::new(&new_abs)
                .contents_first(true)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_dir())
            {
                // Fails, and should, for a folder with anything in it.
                let _ = fs::remove_dir(entry.path());
            }
        }
        crate::engine::indexer::refresh_folder_rows(conn, root, &[old_key, new_key])?;
    }
    db::note_graph_changed();
    Ok(())
}

/// Moves the rows below `from` whose file is at its place below `to` instead.
fn repair_rows(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    row: &RelocationRow,
    from: &str,
    to: &str,
) -> Result<(), String> {
    let sep = if from.contains('\\') { '\\' } else { '/' };
    let prefix = format!("{from}{sep}");
    let upper = vault_tree::prefix_upper_bound(&prefix);
    let root_key = vault_tree::vault_root_key(root);
    let page = |sql: &str, values: &[&str]| -> Result<Vec<String>, String> {
        let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    };
    // Knowledge rows, then legacy rows that have none.
    for knowledge in [true, false] {
        let mut after = String::new();
        loop {
            let paths = if knowledge {
                page(
                    RELOCATE_PATHS_PAGE_SQL,
                    &[vault_id, from, &upper, &prefix, &after],
                )?
            } else {
                page(REPAIR_NOTES_PAGE_SQL, &[from, &upper, &prefix, &after])?
            };
            let Some(last) = paths.last() else {
                break;
            };
            after = last.clone();
            let updates: Vec<RelocationUpdate> = paths
                .iter()
                .filter_map(|path| {
                    let target = format!("{to}{}", path.get(from.len()..)?);
                    if on_disk(root, Path::new(path)) || !on_disk(root, Path::new(&target)) {
                        return None;
                    }
                    let rel = vault_tree::relative_slashes(root, Path::new(&target))?;
                    let stem = |p: &str| {
                        Path::new(p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                    };
                    let new_title = stem(&target).filter(|title| Some(title) != stem(path).as_ref());
                    Some(RelocationUpdate {
                        old_abs: path.clone(),
                        new_abs: target,
                        new_parent: parent_rel_of(&rel),
                        new_title,
                    })
                })
                .collect();
            for slice in updates.chunks(RELOCATION_SLICE) {
                let _mutation = crate::knowledge::operations::lock_writable(conn)?;
                let tx = db::begin_immediate(conn)?;
                tx.execute_batch("PRAGMA defer_foreign_keys=ON")
                    .map_err(|e| e.to_string())?;
                let mut free = Vec::with_capacity(slice.len());
                for update in slice {
                    let taken: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM knowledge_notes WHERE path=?1 AND deleted=0)",
                            [&update.new_abs],
                            |r| r.get(0),
                        )
                        .map_err(|e| e.to_string())?;
                    if !taken {
                        free.push(update.clone());
                    }
                }
                apply_relocation_updates_in_tx(&tx, &free)?;
                // A note move counted the note in its new folder at once.
                if row.kind == "note" {
                    for update in &free {
                        let parent = vault_tree::note_parent_rel(root, &update.old_abs);
                        if parent != update.new_parent {
                            vault_tree::adjust_folder_note_count(&tx, &root_key, &parent, -1)?;
                            vault_tree::adjust_folder_note_count(
                                &tx,
                                &root_key,
                                &update.new_parent,
                                1,
                            )?;
                        }
                    }
                }
                tx.commit().map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Tells the app what a failed move left: the move undone, or, when the files
/// are in both places, that it has to read the tree again.
fn report_failed_relocation(
    app: &AppHandle,
    conn: &Connection,
    root: &Path,
    row: &RelocationRow,
) {
    let root_key = vault_tree::vault_root_key(root);
    let undone = !on_disk(root, &join_root(root, &row.new_rel))
        && on_disk(root, &join_root(root, &row.old_rel));
    if undone {
        let draft = vault_tree::VaultTreeDeltaDraft {
            kind: "moved".into(),
            added_notes: Vec::new(),
            removed_paths: Vec::new(),
            moved_entries: vec![vault_tree::VaultTreeDeltaMove {
                kind: row.kind.clone(),
                old_relative_path: row.new_rel.clone(),
                new_relative_path: row.old_rel.clone(),
            }],
            added_folders: Vec::new(),
            removed_folders: Vec::new(),
        };
        vault_tree::emit_delta_best_effort(app, Some(conn), root, &root_key, draft);
    } else {
        vault_tree::emit_tree_resync(app, Some(conn), root, &root_key, "bulk");
    }
    crate::bump_dictionary_revision(app);
}

fn validate_relocate_paths(
    kind: &str,
    old_relative_path: &str,
    new_relative_path: &str,
) -> Result<(String, String), String> {
    let old_rel = vault_tree::normalize_relative_path(old_relative_path)
        .ok_or_else(|| "INVALID_INPUT: oldRelativePath is invalid".to_string())?;
    let new_rel = vault_tree::normalize_relative_path(new_relative_path)
        .ok_or_else(|| "INVALID_INPUT: newRelativePath is invalid".to_string())?;
    if old_rel.is_empty() || new_rel.is_empty() {
        return Err("INVALID_INPUT: relocation paths must not be empty".into());
    }
    let max_depth = crate::MAX_VAULT_FOLDER_DEPTH;
    let depth = |rel: &str, folder: bool| {
        let count = rel.split('/').filter(|p| !p.is_empty()).count();
        if folder {
            count
        } else {
            count.saturating_sub(1)
        }
    };
    let folder = kind == "folder";
    if depth(&new_rel, folder) > max_depth {
        return Err(format!(
            "INVALID_INPUT: Folders can be nested up to {max_depth} levels deep"
        ));
    }
    if kind == "folder" {
        let case_only = new_rel != old_rel && new_rel.eq_ignore_ascii_case(&old_rel);
        if new_rel == old_rel || (!case_only && rel_under(&new_rel, &old_rel)) {
            return Err("CONFLICT: A folder cannot be moved into itself or a descendant".into());
        }
    }
    if kind == "note" && old_rel == new_rel {
        return Err("CONFLICT: Source and destination are the same".into());
    }
    Ok((old_rel, new_rel))
}

/// What registering a relocation left for the caller to report.
pub(crate) struct Registered {
    pub(crate) row: RelocationRow,
    added_folders: Vec<String>,
    removed_folders: Vec<String>,
    /// Keeps the watcher off both places.
    mask: crate::engine::indexer::MaskGuard,
}

/// Records a validated relocation, routes reads to it and moves the rows that
/// the caller's view needs at once. The files are moved by the job.
///
/// All of it or none of it: a request that fails must leave no pending row for
/// the next start to carry out, and no routing rule.
pub(crate) fn register_relocation(
    conn: &Connection,
    scope: &crate::knowledge::Scope,
    router: &PathRouter,
    kind: &str,
    old_rel: &str,
    new_rel: &str,
) -> Result<Registered, String> {
    let kind = kind.to_string();
    let old_rel = old_rel.to_string();
    let new_rel = new_rel.to_string();
    let old_abs = join_root(&scope.root, &old_rel);
    let new_abs = join_root(&scope.root, &new_rel);
    crate::purge::check_not_deleting(&old_abs)?;
    crate::purge::check_not_deleting(&new_abs)?;
    let old_key = crate::path_util::path_id(&old_abs);
    let root_key = vault_tree::vault_root_key(&scope.root);
    let sep = if old_key.contains('\\') { '\\' } else { '/' };
    let old_prefix = format!("{old_key}{sep}");
    let old_prefix_upper = vault_tree::prefix_upper_bound(&old_prefix);
    let total_items: i64 = if kind == "note" {
        1
    } else {
        let notes: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0
                   AND path >= ?2 AND path < ?3
                   AND (path = ?2 OR path >= ?4)",
                params![scope.vault_id, old_key, old_prefix_upper, old_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let folder_prefix = format!("{old_rel}/");
        let folder_upper = vault_tree::prefix_upper_bound(&folder_prefix);
        let folders: i64 = conn
            .query_row(
                "SELECT count(*) FROM vault_folders
                 WHERE vault_root=?1
                   AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))",
                params![root_key, old_rel, folder_prefix, folder_upper],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (notes + folders).max(1)
    };

    let relocation_id = format!(
        "reloc_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let row = RelocationRow {
        id: relocation_id.clone(),
        vault_root: root_key.clone(),
        kind: kind.clone(),
        old_rel: old_rel.clone(),
        new_rel: new_rel.clone(),
        state: "pending".into(),
        fs_done: false,
        total_items,
        moved_items: 0,
        error: None,
    };
    let tx = db::begin_immediate(conn).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    save_relocation(&tx, &row).map_err(|e| format!("STORAGE_ERROR: {e}"))?;

    let mut added_folders: Vec<String> = Vec::new();
    let mut removed_folders: Vec<String> = Vec::new();
    if kind == "folder" {
        let old_folders: Vec<String> = {
            let folder_prefix = format!("{old_rel}/");
            let folder_upper = vault_tree::prefix_upper_bound(&folder_prefix);
            let mut stmt = tx
                .prepare(
                    "SELECT rel_path FROM vault_folders
                     WHERE vault_root=?1
                       AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))",
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            let rows = stmt
                .query_map(
                    params![root_key, old_rel, folder_prefix, folder_upper],
                    |r| r.get::<_, String>(0),
                )
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?
        };
        removed_folders = old_folders;
        added_folders = vault_tree::move_folder_rows(&tx, &root_key, &old_rel, &new_rel)
            .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    } else {
        apply_note_relocation(
            &tx,
            &root_key,
            &scope.root,
            &old_rel,
            &new_rel,
            &old_abs,
            &new_abs,
        )?;
    }
    // The rule is in place before the new paths can be read, and is taken back
    // if they never can be.
    let seq = router
        .active_relocations()
        .iter()
        .map(|r| r.seq)
        .max()
        .unwrap_or(0)
        + 1;
    router.add_rule(ActiveRelocation {
        id: relocation_id.clone(),
        vault_root: root_key.clone(),
        kind: kind.clone(),
        old_rel: old_rel.clone(),
        new_rel: new_rel.clone(),
        seq,
    });
    if let Err(e) = tx.commit() {
        router.remove_rule(&relocation_id);
        return Err(format!("STORAGE_ERROR: {e}"));
    }
    // Held until the job takes over, which may first wait for another.
    let mask = crate::engine::indexer::hold_mask(&[old_abs, new_abs]);
    Ok(Registered { row, added_folders, removed_folders, mask })
}

/// Synchronous validation/registration core for `relocate_vault_entry`.
pub fn relocate_vault_entry_sync(
    app: &AppHandle,
    request: RelocateVaultEntryRequest,
) -> Result<RelocateVaultEntryResponse, String> {
    let kind = request.kind.trim().to_lowercase();
    if kind != "folder" && kind != "note" {
        return Err("INVALID_INPUT: kind must be 'note' or 'folder'".into());
    }
    let scope = crate::knowledge::current(app)
        .map_err(|_| "INVALID_INPUT: Open a vault before relocating entries".to_string())?;
    if crate::path_util::compare_key(&crate::path_util::path_id(Path::new(
        request.vault_path.trim(),
    ))) != crate::path_util::compare_key(&crate::path_util::path_id(&scope.root))
    {
        return Err("INVALID_INPUT: vaultPath does not match the active vault".into());
    }
    let (old_rel, new_rel) =
        validate_relocate_paths(&kind, &request.old_relative_path, &request.new_relative_path)?;
    let router = router_from_app(app);
    let old_abs = join_root(&scope.root, &old_rel);
    let new_abs = join_root(&scope.root, &new_rel);
    let old_physical = router.resolve_physical_for_read(&scope.root, &old_abs);
    if !old_physical.exists() {
        return Err(format!(
            "NOT_FOUND: Source does not exist: {}",
            vault_tree::normalized_abs(&old_abs)
        ));
    }
    let new_physical = router.resolve_physical_for_read(&scope.root, &new_abs);
    let old_key = crate::path_util::path_id(&old_abs);
    let new_key = crate::path_util::path_id(&new_abs);
    let same_note_identity = (kind == "note" || kind == "folder")
        && old_key != new_key
        && crate::path_util::compare_key(&old_key) == crate::path_util::compare_key(&new_key);
    let new_physical_key = crate::path_util::path_id(&new_physical);
    let old_physical_key = crate::path_util::path_id(&old_physical);
    let new_is_same_physical = same_note_identity
        && crate::path_util::compare_key(&new_physical_key)
            == crate::path_util::compare_key(&old_physical_key);
    if (new_abs.exists() && !same_note_identity)
        || (new_physical.exists() && !new_is_same_physical)
    {
        return Err(format!(
            "CONFLICT: Destination already exists: {}",
            vault_tree::normalized_abs(&new_abs)
        ));
    }
    if kind == "folder" && old_physical == new_physical {
        return Err("CONFLICT: Destination already exists".into());
    }

    let root_key = vault_tree::vault_root_key(&scope.root);
    let conn = db::init_db(app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let Registered { row, added_folders, removed_folders, mask } =
        register_relocation(&conn, &scope, &router, &kind, &old_rel, &new_rel)?;
    let relocation_id = row.id.clone();
    let total_items = row.total_items;
    db::note_graph_changed();
    let draft = vault_tree::VaultTreeDeltaDraft {
        kind: "moved".into(),
        added_notes: Vec::new(),
        removed_paths: Vec::new(),
        moved_entries: vec![vault_tree::VaultTreeDeltaMove {
            kind: kind.clone(),
            old_relative_path: old_rel.clone(),
            new_relative_path: new_rel.clone(),
        }],
        added_folders,
        removed_folders,
    };
    vault_tree::emit_delta_best_effort(app, Some(&conn), &scope.root, &root_key, draft);
    crate::bump_dictionary_revision(app);

    let app_clone = app.clone();
    let scope_clone = scope.clone();
    let router_clone = router.clone();
    let row_clone = row.clone();
    std::thread::spawn(move || {
        let _mask = mask;
        let Ok(conn) = db::init_db(&app_clone) else {
            return;
        };
        let emit_app = app_clone.clone();
        let emit = move |progress: VaultRelocationProgress| emit_progress(&emit_app, progress);
        let failed = run_relocation_job(
            &conn,
            &scope_clone.vault_id,
            &scope_clone.root,
            &router_clone,
            row_clone.clone(),
            &emit,
        )
        .is_err();
        if failed {
            report_failed_relocation(&app_clone, &conn, &scope_clone.root, &row_clone);
        }
    });

    Ok(RelocateVaultEntryResponse {
        success: true,
        relocation_id,
        old_path: vault_tree::normalized_abs(&old_abs),
        new_path: vault_tree::normalized_abs(&new_abs),
        old_relative_path: old_rel,
        new_relative_path: new_rel,
        background: true,
        total_items: total_items.max(0) as usize,
        error: None,
    })
}

#[tauri::command]
pub async fn relocate_vault_entry(
    app: AppHandle,
    request: RelocateVaultEntryRequest,
) -> Result<RelocateVaultEntryResponse, String> {
    let _writing = crate::offload::writing();
    tauri::async_runtime::spawn_blocking(move || relocate_vault_entry_sync(&app, request))
        .await
        .map_err(|e| e.to_string())?
}

/// Helper used by tests to wait for a relocation row to reach a terminal state.
#[allow(dead_code)]
pub fn wait_for_relocation(
    conn: &Connection,
    id: &str,
    timeout: Duration,
) -> Result<RelocationRow, String> {
    let start = std::time::Instant::now();
    loop {
        if let Some(row) = load_relocation_row(conn, id)? {
            if row.state == "done" || row.state == "failed" {
                return Ok(row);
            }
        }
        if start.elapsed() > timeout {
            return Err(format!("Relocation {id} did not finish in time"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Lookup helper for tests.
#[allow(dead_code)]
pub fn get_relocation_row(conn: &Connection, id: &str) -> Result<Option<RelocationRow>, String> {
    load_relocation_row(conn, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, old: &str, new: &str) -> ActiveRelocation {
        ActiveRelocation {
            id: id.into(),
            vault_root: String::new(),
            kind: "folder".into(),
            old_rel: old.into(),
            new_rel: new.into(),
            seq: 0,
        }
    }

    #[test]
    fn router_resolves_chained_relocations_and_migrates_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("A")).unwrap();
        fs::write(root.join("A/Note.md"), "old").unwrap();
        let router = PathRouter::default();
        router.add_rule(rule("r1", "A", "B"));
        router.add_rule(rule("r2", "B", "C"));
        assert_eq!(router.remap_logical_rel("A/Note.md"), "C/Note.md");
        assert_eq!(router.remap_logical_rel("A"), "C");

        let logical = root.join("C/Note.md");
        let physical_read = router.resolve_physical_for_read(root, &logical);
        assert_eq!(physical_read, root.join("A/Note.md"));
        let physical_write = router.resolve_physical_for_write(root, &logical);
        assert_eq!(physical_write, root.join("C/Note.md"));
        assert!(root.join("C/Note.md").exists());
        assert!(!root.join("A/Note.md").exists());
        fs::write(router.resolve_physical_for_write(root, &logical), "new").unwrap();
        assert_eq!(fs::read_to_string(root.join("C/Note.md")).unwrap(), "new");
    }

    #[test]
    fn rewrite_wikilinks_updates_path_qualified_and_title_links() {
        let content = "See [[OldFolder/Note]] and [[OldFolder/Sub/Note|alias]] and [[Old]].";
        let rewritten = rewrite_wikilinks(content, "folder", "OldFolder", "NewFolder", "Old", "New");
        assert!(rewritten.contains("[[NewFolder/Note]]"), "{rewritten}");
        assert!(rewritten.contains("[[NewFolder/Sub/Note|alias]]"), "{rewritten}");
        let renamed = rewrite_wikilinks(
            "Link [[Old]] [[Old#h|shown]] [[OldFolder/Old]]",
            "note",
            "OldFolder/Old.md",
            "NewFolder/New.md",
            "Old",
            "New",
        );
        assert!(renamed.contains("[[New]]"), "{renamed}");
        assert!(renamed.contains("[[New#h|shown]]"), "{renamed}");
        assert!(renamed.contains("[[NewFolder/New]]"), "{renamed}");
    }

    fn setup_vault(files: &[(&str, &str)]) -> (tempfile::TempDir, db::Database, crate::knowledge::Scope, String, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for (rel, content) in files {
            let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, content).unwrap();
        }
        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let root_key = vault_tree::vault_root_key(&root);
        (dir, database, scope, root_key, root)
    }

    fn insert_row(
        conn: &Connection,
        root_key: &str,
        id: &str,
        kind: &str,
        old_rel: &str,
        new_rel: &str,
        state: &str,
        fs_done: bool,
        total: i64,
    ) {
        conn.execute(
            "INSERT INTO vault_relocations(id,vault_root,kind,old_rel,new_rel,state,fs_done,total_items,moved_items,error)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,NULL)",
            params![id, root_key, kind, old_rel, new_rel, state, if fs_done { 1i64 } else { 0i64 }, total],
        )
        .unwrap();
    }

    fn rule_for(root_key: &str, id: &str, kind: &str, old_rel: &str, new_rel: &str) -> ActiveRelocation {
        ActiveRelocation {
            id: id.into(),
            vault_root: root_key.into(),
            kind: kind.into(),
            old_rel: old_rel.into(),
            new_rel: new_rel.into(),
            seq: 0,
        }
    }

    #[test]
    fn a_locked_database_only_delays_a_move() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("A")).unwrap();
        fs::write(root.join("A").join("Note.md"), "# Note").unwrap();
        let file = root.join(".test.sqlite");
        let database = db::Database::open(&file).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let row = RelocationRow {
            id: "reloc_busy".into(),
            vault_root: vault_tree::vault_root_key(&root),
            kind: "folder".into(),
            old_rel: "A".into(),
            new_rel: "B".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 2,
            moved_items: 0,
            error: None,
        };
        save_relocation(conn, &row).unwrap();
        let other = Connection::open(&file).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(20)).unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        });
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .unwrap();
        holder.join().unwrap();
        let row = get_relocation_row(conn, "reloc_busy").unwrap().unwrap();
        assert_eq!(row.state, "done");
        let moved = crate::path_util::path_id(&root.join("B").join("Note.md"));
        let found: i64 = conn
            .query_row("SELECT count(*) FROM notes WHERE id=?1", [&moved], |r| r.get(0))
            .unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn relocation_worker_moves_files_updates_sqlite_rewrites_links_and_chains() {
        let (_dir, database, scope, root_key, root) = setup_vault(&[
            ("A/Note.md", "# Note\n\nBody"),
            ("A/Sub/Deep.md", "# Deep\n\n[[A/Note]]"),
            ("Index.md", "# Index\n\n[[A/Note]] [[A/Sub/Deep]]"),
        ]);
        let conn = &database.conn;
        let router = PathRouter::default();

        let row = RelocationRow {
            id: "reloc_a".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "A".into(),
            new_rel: "Archive/A".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 5,
            moved_items: 0,
            error: None,
        };
        save_relocation(conn, &row).unwrap();
        router.add_rule(rule_for(&root_key, "reloc_a", "folder", "A", "Archive/A"));
        let events = std::sync::Mutex::new(Vec::new());
        let emit = |progress: VaultRelocationProgress| events.lock().unwrap().push(progress.state.clone());
        run_relocation_job(conn, &scope.vault_id, &root, &router, row, &emit).unwrap();
        let states = events.into_inner().unwrap();
        assert!(states.contains(&"moving_fs".to_string()), "{states:?}");
        assert!(states.contains(&"updating_index".to_string()), "{states:?}");
        assert!(states.contains(&"rewriting_links".to_string()), "{states:?}");
        assert_eq!(states.last().map(String::as_str), Some("done"));

        assert!(!root.join("A").exists());
        assert!(root.join("Archive/A/Note.md").exists());
        assert!(root.join("Archive/A/Sub/Deep.md").exists());
        let new_note = crate::path_util::path_id(&root.join("Archive/A/Note.md"));
        let old_note = crate::path_util::path_id(&root.join("A/Note.md"));
        let new_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND path=?2",
                params![scope.vault_id, new_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_count, 1);
        let old_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE id=?1",
                params![old_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_count, 0);
        let note_parent: String = conn
            .query_row(
                "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
                params![new_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(note_parent, "Archive/A");
        let sub_note = crate::path_util::path_id(&root.join("Archive/A/Sub/Deep.md"));
        let sub_parent: String = conn
            .query_row(
                "SELECT COALESCE(parent_rel,'') FROM notes WHERE id=?1",
                params![sub_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sub_parent, "Archive/A/Sub");
        let moved_row = get_relocation_row(conn, "reloc_a").unwrap().unwrap();
        assert_eq!(moved_row.state, "done");
        assert!(moved_row.fs_done);
        assert_eq!(moved_row.moved_items, moved_row.total_items);
        let folder_counts: (i64, i64) = conn
            .query_row(
                "SELECT direct_folder_count, direct_note_count FROM vault_folders
                 WHERE vault_root=?1 AND rel_path='Archive/A'",
                params![root_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(folder_counts, (1, 1));

        // Incoming path-qualified wikilinks were rewritten in both notes.
        let index_content = fs::read_to_string(root.join("Index.md")).unwrap();
        assert!(index_content.contains("[[Archive/A/Note]]"), "{index_content}");
        assert!(
            index_content.contains("[[Archive/A/Sub/Deep]]"),
            "{index_content}"
        );
        let deep_content = fs::read_to_string(root.join("Archive/A/Sub/Deep.md")).unwrap();
        assert!(deep_content.contains("[[Archive/A/Note]]"), "{deep_content}");

        // Chained relocation: Archive/A -> Final/A.
        let row2 = RelocationRow {
            id: "reloc_b".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "Archive/A".into(),
            new_rel: "Final/A".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 5,
            moved_items: 0,
            error: None,
        };
        router.add_rule(rule_for(&root_key, "reloc_b", "folder", "Archive/A", "Final/A"));
        save_relocation(conn, &row2).unwrap();
        run_relocation_job(conn, &scope.vault_id, &root, &router, row2, &|_| {}).unwrap();
        assert!(root.join("Final/A/Sub/Deep.md").exists());
        assert!(!root.join("Archive/A").exists());
        let final_note = crate::path_util::path_id(&root.join("Final/A/Note.md"));
        let final_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND path=?2",
                params![scope.vault_id, final_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(final_count, 1);
        let index_content = fs::read_to_string(root.join("Index.md")).unwrap();
        assert!(index_content.contains("[[Final/A/Note]]"), "{index_content}");
    }

    #[test]
    fn relocation_write_and_split_during_active_overlay_land_at_destination() {
        let (_dir, database, scope, root_key, root) = setup_vault(&[
            ("Big/Note.md", "old"),
            ("BigBook/Book.md", "# Book\n\n## One\n\nA\n\n## Two\n\nB"),
        ]);
        let conn = &database.conn;
        let router = PathRouter::default();
        router.add_rule(rule_for(&root_key, "reloc_w", "folder", "Big", "Moved/Big"));
        router.add_rule(rule_for(
            &root_key,
            "reloc_split",
            "folder",
            "BigBook",
            "Archive/BigBook",
        ));

        // Read falls back to old physical; write migrates to new logical path.
        let logical = root.join("Moved/Big/Note.md");
        assert_eq!(
            router.resolve_physical_for_read(&root, &logical),
            root.join("Big/Note.md")
        );
        let physical = router.resolve_physical_for_write(&root, &logical);
        assert!(physical.ends_with("Moved/Big/Note.md") || physical.ends_with("Moved\\Big\\Note.md"), "{}", physical.display());
        fs::write(&physical, "updated").unwrap();
        assert_eq!(fs::read_to_string(root.join("Moved/Big/Note.md")).unwrap(), "updated");
        assert!(!root.join("Big/Note.md").exists());

        // Atomic split against a logical path inside an in-flight folder move.
        let request = crate::structure::ApplyNoteSplitRequest {
            vault_path: scope.root.to_string_lossy().to_string(),
            parent_note_path: root.join("Archive/BigBook/Book.md").to_string_lossy().to_string(),
            parent_content: "# Book\n\n## Sections\n\n- [[One]]\n".into(),
            section_dir: "Archive/BigBook/Book".into(),
            sections: vec![
                crate::structure::ApplyNoteSplitSection {
                    title: "One".into(),
                    file_name: "One".into(),
                    content: "# One\n\nBody A\n".into(),
                },
                crate::structure::ApplyNoteSplitSection {
                    title: "Two".into(),
                    file_name: "Two".into(),
                    content: "# Two\n\nBody B\n".into(),
                },
            ],
        };
        let (response, _draft) =
            crate::structure::apply_note_split_core(conn, &scope, &router, request).unwrap();
        assert_eq!(response.section_dir, "Archive/BigBook/Book");
        assert_eq!(response.created_paths.len(), 2);
        assert!(root.join("Archive/BigBook/Book/One.md").exists());
        assert!(root.join("Archive/BigBook/Book/Two.md").exists());
        assert!(root.join("Archive/BigBook/Book.md").exists());
        assert!(!root.join("BigBook/Book.md").exists());
        let parent_updated = fs::read_to_string(root.join("Archive/BigBook/Book.md")).unwrap();
        assert!(parent_updated.contains("## Sections"));
        let split_note = crate::path_util::path_id(&root.join("Archive/BigBook/Book/One.md"));
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE id=?1",
                params![split_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn crash_recovery_resumes_interrupted_relocation() {
        let (_dir, database, scope, root_key, root) = setup_vault(&[("Crash/One.md", "# One")]);
        let conn = &database.conn;
        // Simulate: fs move already completed, DB path rewrite never ran.
        fs::rename(root.join("Crash"), root.join("CrashNew")).unwrap();
        insert_row(
            conn,
            &root_key,
            "reloc_crash",
            "folder",
            "Crash",
            "CrashNew",
            "updating_index",
            true,
            2,
        );
        let pending = pending_relocations(conn, &root_key).unwrap();
        assert_eq!(pending.len(), 1);
        let router = PathRouter::default();
        for row in pending {
            router.add_rule(rule_for(
                &root_key,
                &row.id,
                &row.kind,
                &row.old_rel,
                &row.new_rel,
            ));
            run_relocation_job(conn, &scope.vault_id, &root, &router, row, &|_| {}).unwrap();
        }
        let new_note = crate::path_util::path_id(&root.join("CrashNew/One.md"));
        let db_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND path=?2",
                params![scope.vault_id, new_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(db_count, 1);
        assert!(pending_relocations(conn, &root_key).unwrap().is_empty());
        let row = get_relocation_row(conn, "reloc_crash").unwrap().unwrap();
        assert_eq!(row.state, "done");
    }

    #[test]
    fn relocation_prefix_ranges_handle_wildcards_and_error_propagates() {
        let (_dir, database, scope, root_key, root) = setup_vault(&[
            ("A/Note.md", "# Note"),
            ("AB/Other.md", "# Other"),
            ("100%_done/q_1/Keep.md", "# Keep"),
        ]);
        let conn = &database.conn;

        // Folder name with LIKE wildcards and a sibling sharing the prefix.
        let row = RelocationRow {
            id: "reloc_wild".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "100%_done/q_1".into(),
            new_rel: "100%_done/q_2".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 2,
            moved_items: 0,
            error: None,
        };
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .unwrap();
        assert!(root.join("100%_done/q_2/Keep.md").exists());
        assert!(!root.join("100%_done/q_1/Keep.md").exists());

        let row = RelocationRow {
            id: "reloc_a".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "A".into(),
            new_rel: "Moved/A".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 3,
            moved_items: 0,
            error: None,
        };
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .unwrap();
        assert!(root.join("Moved/A/Note.md").exists());
        assert!(root.join("AB/Other.md").exists());
        let ab_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM notes WHERE id LIKE '%AB%Other.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ab_count, 1);

        // An UPDATE failure must fail the relocation instead of being swallowed.
        let old_abs = crate::path_util::path_id(&root.join("Moved/A/Note.md"));
        conn.execute(
            "INSERT OR IGNORE INTO backlinks(source_path,target_path) VALUES (?1,?1)",
            params![old_abs],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_backlinks_update BEFORE UPDATE ON backlinks
             BEGIN SELECT RAISE(ABORT, 'nope'); END;",
        )
        .unwrap();
        let row = RelocationRow {
            id: "reloc_fail".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "Moved".into(),
            new_rel: "Moved2".into(),
            state: "pending".into(),
            fs_done: true,
            total_items: 3,
            moved_items: 0,
            error: None,
        };
        save_relocation(conn, &row).unwrap();
        let result =
            run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {});
        assert!(result.is_err(), "failed SQL update must propagate");
        let row = get_relocation_row(conn, "reloc_fail").unwrap().unwrap();
        assert_eq!(row.state, "failed");
    }

    #[test]
    fn relocation_clears_stale_destination_rows_before_updating() {
        let (_dir, database, scope, root_key, root) =
            setup_vault(&[("A/Note.md", "# Note\n\n@topic")]);
        let conn = &database.conn;
        let old_note = crate::path_util::path_id(&root.join("A/Note.md"));
        let new_note = crate::path_util::path_id(&root.join("Archive/A/Note.md"));
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        conn.execute(
            "INSERT INTO tags(note_id,tag_name) VALUES (?1,'topic')",
            params![new_note],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        conn.execute(
            "INSERT INTO resolved_graph_edges(source,target) VALUES (?1,?2)",
            params![new_note, new_note],
        )
        .unwrap();
        let row = RelocationRow {
            id: "reloc_stale".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "A".into(),
            new_rel: "Archive/A".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 3,
            moved_items: 0,
            error: None,
        };
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .expect("stale destination rows must not fail relocation");
        let new_tags: i64 = conn
            .query_row(
                "SELECT count(*) FROM tags WHERE note_id=?1 AND tag_name='topic'",
                params![new_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_tags, 1);
        let old_rows: i64 = conn
            .query_row(
                "SELECT count(*) FROM tags WHERE note_id=?1",
                params![old_note],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_rows, 0);
    }

    #[test]
    fn case_only_folder_relocation_is_allowed_and_preserves_identity() {
        assert!(validate_relocate_paths("folder", "NoteFolder", "notefolder").is_ok());
        let (_dir, database, scope, root_key, root) =
            setup_vault(&[("NoteFolder/Note.md", "# Note")]);
        let conn = &database.conn;
        let old_note = crate::path_util::path_id(&root.join("NoteFolder/Note.md"));
        let kn_id: String = conn
            .query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![scope.vault_id, old_note],
                |r| r.get(0),
            )
            .unwrap();
        let row = RelocationRow {
            id: "reloc_folder_case".into(),
            vault_root: root_key.clone(),
            kind: "folder".into(),
            old_rel: "NoteFolder".into(),
            new_rel: "notefolder".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 2,
            moved_items: 0,
            error: None,
        };
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .unwrap();
        assert!(root.join("notefolder/Note.md").exists());
        let new_note = crate::path_util::path_id(&root.join("notefolder/Note.md"));
        let moved: Option<String> = conn
            .query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                params![scope.vault_id, new_note],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(moved.as_deref(), Some(kn_id.as_str()));
        let folder_kind: String = conn
            .query_row(
                "SELECT rel_path FROM vault_folders WHERE vault_root=?1 LIMIT 1",
                params![root_key],
                |r| r.get(0),
            )
            .unwrap();
        assert!(folder_kind.eq_ignore_ascii_case("notefolder"), "{folder_kind}");
    }

    #[test]
    fn case_only_note_relocation_preserves_knowledge_identity() {
        let (_dir, database, scope, root_key, root) = setup_vault(&[("note.md", "# note")]);
        let conn = &database.conn;
        let old_id = crate::path_util::path_id(&root.join("note.md"));
        let kn_id: String = conn
            .query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![scope.vault_id, old_id],
                |r| r.get(0),
            )
            .unwrap();
        let row = RelocationRow {
            id: "reloc_case".into(),
            vault_root: root_key.clone(),
            kind: "note".into(),
            old_rel: "note.md".into(),
            new_rel: "Note.md".into(),
            state: "pending".into(),
            fs_done: false,
            total_items: 1,
            moved_items: 0,
            error: None,
        };
        run_relocation_job(conn, &scope.vault_id, &root, &PathRouter::default(), row, &|_| {})
            .unwrap();
        let new_id = crate::path_util::path_id(&root.join("Note.md"));
        let after: String = conn
            .query_row(
                "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                params![scope.vault_id, new_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after, kn_id, "case-only relocation keeps the note UUID");
        assert!(root.join("Note.md").exists());
    }

    #[test]
    fn a_moved_note_keeps_resolved_edges_and_degrees_right() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = crate::db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let path = |rel: &str| {
            crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
        };
        std::fs::create_dir_all(root.join("Old")).unwrap();
        std::fs::create_dir_all(root.join("New")).unwrap();
        for (rel, body) in [("A.md", "[[Old/B]]"), ("Old/B.md", "[[A]]"), ("C.md", "[[B]]")] {
            std::fs::write(path(rel), body).unwrap();
            let title = Path::new(rel).file_stem().unwrap().to_string_lossy().to_string();
            crate::db::upsert_note_with_stat(
                conn,
                &path(rel),
                &title,
                &path(rel),
                &[],
                None,
                None,
                Some(&parent_rel_of(rel)),
            )
            .unwrap();
            crate::knowledge::sync(conn, &vault_id, &path(rel), body).unwrap();
        }
        // Older than the watermark, so only the move itself can be noticed.
        conn.execute("UPDATE knowledge_notes SET updated_at=updated_at-100", [])
            .unwrap();
        crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        std::fs::rename(path("Old/B.md"), path("New/B.md")).unwrap();
        apply_note_relocation_immediate(
            conn,
            &crate::vault_tree::vault_root_key(&root),
            &root,
            "Old/B.md",
            "New/B.md",
            Path::new(&path("Old/B.md")),
            Path::new(&path("New/B.md")),
        )
        .unwrap();
        let (edges, degrees) = crate::resolver::checked_edge_cache(conn, &vault_id, &root);
        assert!(edges.contains(&(path("C.md"), path("New/B.md"))), "{edges:?}");
        assert!(degrees.iter().all(|(node, _)| node != &path("Old/B.md")));
    }

    /// The id of the note at `rel`, after giving it history, a tag, a link and
    /// an embedding.
    fn furnish(conn: &Connection, root: &Path, rel: &str) -> String {
        let path = crate::path_util::path_id(&join_root(root, rel));
        for sql in [
            "INSERT INTO note_history_base(note_path,original_content) VALUES(?1,'earlier')",
            "INSERT OR IGNORE INTO tags(note_id,tag_name) VALUES(?1,'kept')",
            "INSERT OR IGNORE INTO links(source,target) VALUES(?1,'Elsewhere')",
            "INSERT INTO embeddings(note_id,vector,updated_at) VALUES(?1,x'00',1)",
        ] {
            conn.execute(sql, [&path]).unwrap();
        }
        conn.query_row("SELECT id FROM knowledge_notes WHERE path=?1", [&path], |r| r.get(0))
            .unwrap()
    }

    /// The note `id` is at `rel` with everything `furnish` gave it.
    fn assert_furnished(conn: &Connection, root: &Path, rel: &str, id: &str, when: &str) {
        let path = crate::path_util::path_id(&join_root(root, rel));
        let at: Option<String> = conn
            .query_row(
                "SELECT path FROM knowledge_notes WHERE id=?1 AND deleted=0",
                [id],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(at.as_deref(), Some(path.as_str()), "{when}");
        let title = Path::new(rel).file_stem().unwrap().to_string_lossy().into_owned();
        for sql in [
            "SELECT count(*) FROM note_history_base WHERE note_path=?1",
            "SELECT count(*) FROM tags WHERE note_id=?1 AND tag_name='kept'",
            "SELECT count(*) FROM links WHERE source=?1 AND target='Elsewhere'",
            "SELECT count(*) FROM embeddings WHERE note_id=?1",
        ] {
            let found: i64 = conn.query_row(sql, [&path], |r| r.get(0)).unwrap();
            assert_eq!(found, 1, "{when}: {sql} for {rel}");
        }
        let stored: String = conn
            .query_row("SELECT title FROM notes WHERE id=?1", [&path], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, title, "{when}");
    }

    fn folders(conn: &Connection) -> Vec<(String, i64, i64)> {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path,direct_folder_count,direct_note_count
                 FROM vault_folders ORDER BY rel_path",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// Opens a file as a program that shares it with nobody.
    #[cfg(windows)]
    fn hold(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    fn relocate(
        database: &db::Database,
        scope: &crate::knowledge::Scope,
        root: &Path,
        kind: &str,
        old: &str,
        new: &str,
    ) -> (Result<(), String>, Vec<VaultRelocationProgress>) {
        let router = PathRouter::default();
        let done = register_relocation(&database.conn, scope, &router, kind, old, new).unwrap();
        let events = std::cell::RefCell::new(Vec::new());
        let result = run_relocation_job(
            &database.conn,
            &scope.vault_id,
            root,
            &router,
            done.row.clone(),
            &|event| events.borrow_mut().push(event),
        );
        assert!(router.active_relocations().is_empty());
        (result, events.into_inner())
    }

    fn rescan(database: &db::Database, scope: &crate::knowledge::Scope, root: &Path) {
        crate::engine::indexer::index_vault_with_conn(root, &database.conn, scope, None).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_note_another_program_holds_stays_as_it_was() {
        let (_dir, database, scope, _key, root) =
            setup_vault(&[("A/Held.md", "# Held"), ("B/Other.md", "# Other")]);
        let conn = &database.conn;
        let id = furnish(conn, &root, "A/Held.md");
        let before = folders(conn);
        let file = hold(&root.join("A").join("Held.md"));

        let (result, events) =
            relocate(&database, &scope, &root, "note", "A/Held.md", "B/Moved.md");

        assert!(result.is_err());
        let last = events.last().unwrap();
        assert_eq!(last.state, "failed");
        assert!(last.error.is_some());
        assert_furnished(conn, &root, "A/Held.md", &id, "after the failure");
        assert_eq!(folders(conn), before);
        assert!(root.join("A").join("Held.md").exists());
        assert!(!root.join("B").join("Moved.md").exists());
        rescan(&database, &scope, &root);
        assert_furnished(conn, &root, "A/Held.md", &id, "after a rescan");
        drop(file);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_with_a_held_file_stays_as_it_was() {
        let (_dir, database, scope, _key, root) = setup_vault(&[
            ("A/Held.md", "# Held"),
            ("A/Free.md", "# Free"),
            ("A/Sub/Deep.md", "# Deep"),
        ]);
        let conn = &database.conn;
        let held = furnish(conn, &root, "A/Held.md");
        let free = furnish(conn, &root, "A/Free.md");
        let before = folders(conn);
        let file = hold(&root.join("A").join("Held.md"));

        let (result, _) = relocate(&database, &scope, &root, "folder", "A", "B");

        assert!(result.is_err());
        for when in ["after the failure", "after a rescan"] {
            assert_furnished(conn, &root, "A/Held.md", &held, when);
            assert_furnished(conn, &root, "A/Free.md", &free, when);
            assert_eq!(folders(conn), before, "{when}");
            assert!(!root.join("B").exists(), "{when}");
            rescan(&database, &scope, &root);
        }
        drop(file);
    }

    /// An earlier run moved one file and could not move the rest.
    #[cfg(windows)]
    #[test]
    fn a_partly_moved_folder_has_its_rows_where_its_files_are() {
        let (_dir, database, scope, _key, root) =
            setup_vault(&[("A/Held.md", "# Held"), ("A/Gone.md", "# Gone")]);
        let conn = &database.conn;
        let held = furnish(conn, &root, "A/Held.md");
        let gone = furnish(conn, &root, "A/Gone.md");
        fs::create_dir_all(root.join("B")).unwrap();
        fs::rename(root.join("A").join("Gone.md"), root.join("B").join("Gone.md")).unwrap();
        let file = hold(&root.join("A").join("Held.md"));

        let (result, _) = relocate(&database, &scope, &root, "folder", "A", "B");

        assert!(result.is_err());
        for when in ["after the failure", "after a rescan"] {
            assert_furnished(conn, &root, "A/Held.md", &held, when);
            assert_furnished(conn, &root, "B/Gone.md", &gone, when);
            assert_eq!(
                folders(conn),
                vec![("A".to_string(), 0, 1), ("B".to_string(), 0, 1)],
                "{when}"
            );
            rescan(&database, &scope, &root);
        }
        drop(file);
    }

    #[cfg(windows)]
    #[test]
    fn a_move_waits_a_moment_for_a_held_file() {
        for kind in ["note", "folder"] {
            let (_dir, database, scope, _key, root) = setup_vault(&[("A/Held.md", "# Held")]);
            let id = furnish(&database.conn, &root, "A/Held.md");
            let file = hold(&root.join("A").join("Held.md"));
            let release = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(700));
                drop(file);
            });
            let (old, new, moved) = match kind {
                "note" => ("A/Held.md", "A/Freed.md", "A/Freed.md"),
                _ => ("A", "B", "B/Held.md"),
            };
            let (result, _) = relocate(&database, &scope, &root, kind, old, new);
            release.join().unwrap();
            assert_eq!(result, Ok(()), "{kind}");
            assert_furnished(&database.conn, &root, moved, &id, kind);
        }
    }

    /// Both spellings "exist" to the file system, which must not be taken for
    /// a copy already made.
    #[cfg(windows)]
    #[test]
    fn a_failed_case_rename_keeps_every_file() {
        let (_dir, database, scope, _key, root) =
            setup_vault(&[("Area/Held.md", "# Held"), ("Area/Free.md", "# Free")]);
        let conn = &database.conn;
        let free = furnish(conn, &root, "Area/Free.md");
        let file = hold(&root.join("Area").join("Held.md"));

        let (result, _) = relocate(&database, &scope, &root, "folder", "Area", "AREA");

        drop(file);
        assert!(root.join("Area").join("Free.md").exists());
        assert!(root.join("Area").join("Held.md").exists());
        assert!(result.is_err());
        assert_furnished(conn, &root, "Area/Free.md", &free, "after the failure");
    }

    /// The app stopped between a failed move and the repair of its rows.
    #[test]
    fn a_rescan_leaves_an_unrepaired_move_alone_and_the_next_open_repairs_it() {
        let (_dir, database, scope, _key, root) = setup_vault(&[("A/Note.md", "# Note")]);
        let conn = &database.conn;
        let id = furnish(conn, &root, "A/Note.md");
        let router = PathRouter::default();
        let done = register_relocation(conn, &scope, &router, "note", "A/Note.md", "A/New.md")
            .unwrap();
        let mut row = done.row.clone();
        row.state = "repairing".into();
        row.error = Some("the file is in use".into());
        save_relocation(conn, &row).unwrap();

        rescan(&database, &scope, &root);
        assert_furnished(conn, &root, "A/New.md", &id, "the rescan leaves it");

        let waiting = pending_relocations(conn, &row.vault_root).unwrap();
        assert_eq!(waiting.len(), 1);
        let result = run_relocation_job(
            conn,
            &scope.vault_id,
            &root,
            &PathRouter::default(),
            waiting[0].clone(),
            &|_| {},
        );
        assert_eq!(result, Err("the file is in use".to_string()));
        assert_furnished(conn, &root, "A/Note.md", &id, "after the repair");
        assert!(pending_relocations(conn, &row.vault_root).unwrap().is_empty());
        rescan(&database, &scope, &root);
        assert_furnished(conn, &root, "A/Note.md", &id, "after a rescan");
    }

    /// Polls for up to `secs` seconds.
    fn unmasked_within(path: &Path, secs: u64) -> bool {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while crate::engine::indexer::is_self_write(path) {
            if std::time::Instant::now() > until {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        true
    }

    #[test]
    fn a_move_stops_masking_when_its_job_is_done() {
        let (_dir, database, scope, _root_key, root) =
            setup_vault(&[("A/Note.md", "# Note"), ("Solo.md", "# Solo")]);
        let router = PathRouter::default();
        for (kind, old, new) in [("folder", "A", "B"), ("note", "Solo.md", "Single.md")] {
            let done =
                register_relocation(&database.conn, &scope, &router, kind, old, new).unwrap();
            let row = done.row.clone();
            run_relocation_job(&database.conn, &scope.vault_id, &root, &router, row, &|_| {})
                .unwrap();
            drop(done);
            for rel in [old, new] {
                let path = join_root(&root, rel);
                assert!(unmasked_within(&path, 6), "{rel} is still masked");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod cost_tests {
    use super::*;
    use std::sync::atomic::AtomicU64 as Steps;

    unsafe extern "C" fn tick(data: *mut std::ffi::c_void) -> std::ffi::c_int {
        // SAFETY: `data` is the counter `steps` registers, which outlives it.
        unsafe { (*data.cast::<Steps>()).fetch_add(1, Ordering::Relaxed) };
        0
    }

    /// The SQLite VM steps of everything `work` runs on `conn`: every row a
    /// statement walks over costs some, which the clock does not show reliably.
    pub(crate) fn steps(conn: &Connection, work: impl FnOnce()) -> u64 {
        let count = Steps::new(0);
        // SAFETY: the handler is removed again before `count` goes.
        unsafe {
            let data = std::ptr::from_ref(&count).cast_mut().cast();
            rusqlite::ffi::sqlite3_progress_handler(conn.handle(), 1, Some(tick), data);
        }
        work();
        unsafe {
            rusqlite::ffi::sqlite3_progress_handler(conn.handle(), 0, None, std::ptr::null_mut());
        }
        count.load(Ordering::Relaxed)
    }

    pub(crate) struct Vault {
        _dir: tempfile::TempDir,
        pub db: db::Database,
        pub db_path: PathBuf,
        pub scope: crate::knowledge::Scope,
        pub root: PathBuf,
    }

    impl Vault {
        /// A few real notes, and `filler` rows of every table beside them.
        pub fn new(filler: usize) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(dir.path()).unwrap().join("vault");
            let mut files = vec![
                ("T.md".to_string(), "# T\n\n[[L]] #topic".to_string()),
                ("L.md".to_string(), "# L\n\n[[T]] [[F/n0]] [[Gone]]".to_string()),
                ("D.md".to_string(), "# D\n\n[[L]]".to_string()),
                ("Old.md".to_string(), "---\naliases: [older]\n---\n# Old\n\n[[L]]".to_string()),
                ("M/m.md".to_string(), "# m\n\n[[L]]".to_string()),
            ];
            for i in 0..5 {
                files.push((format!("F/n{i}.md"), format!("# n{i}\n\n[[T]]")));
            }
            for (rel, content) in &files {
                let path = root.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
            }
            let db_path = dir.path().join("prism.db");
            let db = db::Database::open(&db_path).unwrap();
            let vault_id = crate::knowledge::vault(&db.conn, &root).unwrap();
            let scope = crate::knowledge::Scope {
                vault_id,
                root: root.clone(),
                generation: "test".into(),
            };
            crate::engine::indexer::index_vault_with_conn(&root, &db.conn, &scope, None).unwrap();
            let vault = Self { _dir: dir, db, db_path, scope, root };
            vault.fill(filler);
            vault
        }

        fn fill(&self, filler: usize) {
            let base = crate::path_util::path_id(&self.root.join("zz"));
            let sep = std::path::MAIN_SEPARATOR;
            let vault = &self.scope.vault_id;
            let each = |sql: &str| {
                let sql = format!(
                    "WITH RECURSIVE i(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM i WHERE i<{filler}),
                     f(i,p,k,b) AS (SELECT i, '{base}{sep}' || printf('%06d',i) || '.md',
                                    'k' || i, 'b' || i FROM i) {sql}"
                );
                self.db.conn.execute_batch(&sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
            };
            self.db.conn.execute_batch("BEGIN").unwrap();
            each("INSERT INTO notes(id,title,path,parent_rel) SELECT p,'z'||i,p,'zz' FROM f");
            each(&format!("INSERT INTO knowledge_notes(id,vault_id,path,title,hash,parent_rel) SELECT k,'{vault}',p,'z'||i,'h','zz' FROM f"));
            each("INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,fts_rowid) SELECT b,k,'x','p','','h',0,1,1,1000000+i FROM f");
            each("INSERT INTO knowledge_fts(rowid,block_id,note_id,title,text) SELECT 1000000+i,b,k,'z'||i,'body text' FROM f");
            each("INSERT INTO knowledge_note_meta(note_id,fts_rowid) SELECT k,5000000+i FROM f");
            each("INSERT INTO knowledge_fts(rowid,block_id,note_id,title,text) SELECT 5000000+i,'__meta__',k,'z'||i,'meta' FROM f");
            each("INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) SELECT k,b,'z'||(i+1),1 FROM f");
            each("INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key) SELECT b,'z'||(i+1),k,'z'||(i+1) FROM f");
            each("INSERT INTO knowledge_chunk_blocks(note_id,chunk_id,block_id,input_hash,model) SELECT k,'c',b,'h','m' FROM f");
            each("INSERT INTO knowledge_embedding_provenance(path,kind,hash,model) SELECT p,'note','h','m' FROM f");
            each(&format!("INSERT INTO knowledge_events(vault_id,kind,entity_id) SELECT '{vault}','note_changed',k FROM f"));
            each("INSERT INTO tags(note_id,tag_name) SELECT p,'filler' FROM f");
            each("INSERT INTO aliases(note_id,alias) SELECT p,'alias'||i FROM f");
            each("INSERT INTO links(source,target) SELECT p,'z'||(i+1) FROM f");
            each("INSERT INTO backlinks(source_path,target_path) SELECT p,p FROM f");
            each("INSERT INTO resolved_graph_edges(source,target) SELECT p,p FROM f");
            each(&format!("INSERT INTO graph_node_degree(vault_id,note_id,degree) SELECT '{vault}',p,1 FROM f"));
            each("INSERT INTO embeddings(note_id,vector) SELECT p,x'00' FROM f");
            each("INSERT INTO block_embeddings(note_id,block_id,text,vector) SELECT p,b,'x',x'00' FROM f");
            each("INSERT INTO block_vectors_i8(note_id,block_id,scale,vector) SELECT p,b,1.0,x'00' FROM f");
            each("INSERT INTO denied_links(note_path,kind,target) SELECT p,'keyword','x' FROM f");
            each("INSERT INTO note_history_base(note_path,original_content) SELECT p,'x' FROM f");
            each("INSERT INTO note_history_deltas(note_path,delta_patch) SELECT p,'x' FROM f");
            each(&format!("INSERT INTO document_outputs(vault_id,document_id,output_key,note_id,path,revision,fingerprint,physical_id) SELECT '{vault}','d'||i,'o',k,p,'r','f','x' FROM f"));
            self.db.conn.execute_batch("COMMIT").unwrap();
        }

        pub fn path(&self, rel: &str) -> String {
            crate::path_util::path_id(
                &self.root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
            )
        }

        fn relocate(&self, router: &PathRouter, kind: &str, old: &str, new: &str) {
            let done = register_relocation(&self.db.conn, &self.scope, router, kind, old, new)
                .unwrap();
            run_relocation_job(
                &self.db.conn,
                &self.scope.vault_id,
                &self.scope.root,
                router,
                done.row,
                &|_| {},
            )
            .unwrap();
        }
    }

    /// What the `rename_file` command does to the database.
    fn rename_file_rows(v: &Vault, old_rel: &str, new_rel: &str) {
        let conn = &v.db.conn;
        let (old, new) = (v.path(old_rel), v.path(new_rel));
        fs::rename(v.root.join(old_rel), v.root.join(new_rel)).unwrap();
        let content = fs::read_to_string(&new).unwrap();
        crate::knowledge::move_path(conn, &old, &new).unwrap();
        crate::knowledge::sync(conn, &v.scope.vault_id, &new, &content).unwrap();
        let aliases = crate::watcher::extract_aliases(&content);
        db::upsert_note_with_stat(conn, &new, "t", &new, &aliases, None, None, Some("")).unwrap();
        db::sync_note_tags(conn, &new, &content).unwrap();
        db::update_links_flat(conn, &new, &db::extract_applied_links(&content)).unwrap();
        crate::move_note_embedding_rows(conn, &old, &new).unwrap();
        conn.execute("DELETE FROM notes WHERE id=?1", [&old]).unwrap();
        for sql in [
            "UPDATE backlinks SET source_path=?1 WHERE source_path=?2",
            "UPDATE backlinks SET target_path=?1 WHERE target_path=?2",
            "UPDATE links SET source=?1 WHERE source=?2",
        ] {
            // The command ignores a failure here.
            let _ = conn.execute(sql, [&new, &old]);
        }
    }

    /// The steps of each way of moving, removing and adding notes.
    fn costs(filler: usize) -> Vec<(&'static str, u64)> {
        let v = Vault::new(filler);
        let conn = &v.db.conn;
        let router = PathRouter::default();
        let root_key = vault_tree::vault_root_key(&v.root);
        let mut costs = Vec::new();
        costs.push(("relocate a note", steps(conn, || v.relocate(&router, "note", "T.md", "U.md"))));
        costs.push(("relocate a folder", steps(conn, || v.relocate(&router, "folder", "F", "G"))));
        costs.push(("delete a note", steps(conn, || crate::purge_deleted_note_rows(conn, &v.path("D.md")))));
        costs.push(("rename_file", steps(conn, || rename_file_rows(&v, "Old.md", "New.md"))));
        costs.push((
            "rename_folder",
            steps(conn, || {
                fs::rename(v.root.join("M"), v.root.join("N")).unwrap();
                vault_tree::move_folder_tree_rows(
                    conn,
                    &root_key,
                    &v.path("M"),
                    &v.path("N"),
                    "M",
                    "N",
                )
                .unwrap();
            }),
        ));
        costs.push((
            "create a note",
            steps(conn, || {
                let new = v.path("C.md");
                crate::knowledge::sync(conn, &v.scope.vault_id, &new, "# C\n\n[[L]]").unwrap();
                db::upsert_note_with_stat(conn, &new, "C", &new, &[], None, None, Some("")).unwrap();
                db::sync_note_tags(conn, &new, "# C").unwrap();
                db::update_links_flat(conn, &new, &["L".to_string()]).unwrap();
            }),
        ));
        costs.push((
            "the change event",
            steps(conn, || {
                let _: Option<i64> = conn
                    .query_row(crate::knowledge::LATEST_PATH_EVENT_SQL, [v.path("U.md")], |r| r.get(0))
                    .optional()
                    .unwrap();
            }),
        ));
        costs
    }

    #[test]
    fn moving_and_deleting_does_not_cost_more_in_a_larger_vault() {
        let (small, large) = (costs(2_000), costs(20_000));
        let mut grown = Vec::new();
        for ((what, small), (_, large)) in small.iter().zip(&large) {
            println!("STEPS {what}: {small} at 2,000 notes, {large} at 20,000");
            if *large > small * 3 / 2 + 2_000 {
                grown.push(format!("{what}: {small} -> {large}"));
            }
        }
        assert!(grown.is_empty(), "cost grows with the vault: {grown:#?}");
    }

    #[test]
    fn a_move_clears_every_row_a_deleted_note_left_at_the_destination() {
        let v = Vault::new(50);
        let conn = &v.db.conn;
        let router = PathRouter::default();
        let ghost = v.path("U.md");
        let vault = &v.scope.vault_id;
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,deleted,empty_fts_rowid) VALUES('ghost','{vault}','{ghost}','U','h',1,9001);
             INSERT INTO knowledge_blocks(id,note_id,text,kind,heading_path,hash,ordinal,start_line,end_line,fts_rowid) VALUES('gb','ghost','x','p','','h',0,1,1,9002);
             INSERT INTO knowledge_fts(rowid,block_id,note_id,title,text) VALUES(9001,'','ghost','U','ghostword'),(9002,'gb','ghost','U','ghostword'),(9003,'__meta__','ghost','U','ghostword');
             INSERT INTO knowledge_note_meta(note_id,fts_rowid) VALUES('ghost',9003);
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES('ghost','gb','L',1);
             INSERT INTO knowledge_edge_targets(source_block,target_ref,source,target_key) VALUES('gb','L','ghost','l');
             INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES('k1','b1','{ghost}',1);
             INSERT INTO knowledge_chunk_blocks(note_id,chunk_id,block_id,input_hash,model) VALUES('ghost','c','gb','h','m');
             INSERT INTO block_vectors_i8(note_id,block_id,scale,vector) VALUES('{ghost}','gb',1.0,x'00');
             INSERT INTO tags(note_id,tag_name) VALUES('{ghost}','ghosttag');
             INSERT INTO resolved_graph_edges(source,target) VALUES('{ghost}','{ghost}');
             INSERT INTO document_outputs(vault_id,document_id,output_key,note_id,path,revision,fingerprint,physical_id) VALUES('{vault}','g','o','ghost','{ghost}','r','f','x');"
        ))
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        v.relocate(&router, "note", "T.md", "U.md");
        let left = |sql: &str| -> i64 {
            conn.query_row(sql, [], |r| r.get(0)).unwrap()
        };
        for sql in [
            "SELECT count(*) FROM knowledge_notes WHERE id='ghost'",
            "SELECT count(*) FROM knowledge_blocks WHERE note_id='ghost'",
            "SELECT count(*) FROM knowledge_fts WHERE knowledge_fts MATCH 'ghostword'",
            "SELECT count(*) FROM knowledge_note_meta WHERE note_id='ghost'",
            "SELECT count(*) FROM knowledge_edges WHERE source='ghost'",
            "SELECT count(*) FROM knowledge_edge_targets WHERE source='ghost'",
            "SELECT count(*) FROM knowledge_chunk_blocks WHERE note_id='ghost'",
            "SELECT count(*) FROM block_vectors_i8 WHERE block_id='gb'",
            "SELECT count(*) FROM tags WHERE tag_name='ghosttag'",
            "SELECT count(*) FROM document_outputs WHERE document_id='g'",
        ] {
            assert_eq!(left(sql), 0, "{sql}");
        }
        assert_eq!(
            left(&format!("SELECT count(*) FROM knowledge_edges WHERE target_ref='{ghost}'")),
            0,
            "edges written with the destination's full path"
        );
        let moved: i64 = conn
            .query_row(
                "SELECT count(*) FROM knowledge_notes WHERE path=?1 AND deleted=0",
                [&ghost],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(moved, 1);
    }

    #[test]
    fn a_relocation_that_cannot_be_registered_leaves_nothing_behind() {
        for (kind, old, new, table) in [
            ("note", "T.md", "U.md", "knowledge_notes"),
            ("folder", "F", "G", "vault_folders"),
        ] {
            let v = Vault::new(0);
            let conn = &v.db.conn;
            let router = PathRouter::default();
            let event = if table == "vault_folders" { "INSERT" } else { "UPDATE" };
            conn.execute_batch(&format!(
                "CREATE TRIGGER fail BEFORE {event} ON {table} BEGIN SELECT RAISE(FAIL,'injected'); END"
            ))
            .unwrap();
            let snapshot = || -> Vec<String> {
                let mut stmt = conn
                    .prepare(
                        "SELECT id||'|'||title||'|'||parent_rel FROM notes
                         UNION ALL SELECT path||'|'||revision FROM knowledge_notes
                         UNION ALL SELECT rel_path||'|'||direct_folder_count||'|'||direct_note_count FROM vault_folders
                         UNION ALL SELECT id FROM vault_relocations
                         ORDER BY 1",
                    )
                    .unwrap();
                let rows = stmt.query_map([], |r| r.get(0)).unwrap();
                rows.map(Result::unwrap).collect()
            };
            let before = snapshot();
            assert!(register_relocation(conn, &v.scope, &router, kind, old, new).is_err(), "{kind}");
            assert_eq!(snapshot(), before, "{kind}");
            assert!(router.active_relocations().is_empty(), "{kind}");
        }
    }
}

//! Vault tree snapshot, durable folder counts, and incremental `vault-tree-delta`
//! event helpers for large vaults.

use base64::Engine as _;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::time::Instant;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter, Manager};

use crate::db;
use crate::relocation::PathRouter;

/// Above this many changed notes, callers emit one `vault-tree-resync` instead
/// of per-note `vault-tree-delta` events.
pub(crate) const BULK_RESYNC_THRESHOLD: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeFolderEntry {
    pub relative_path: String,
    pub parent_relative_path: String,
    pub name: String,
    pub direct_folder_count: usize,
    pub direct_note_count: usize,
    pub direct_item_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeNoteEntry {
    pub path: String,
    pub relative_path: String,
    pub title: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeSnapshot {
    pub total_notes: usize,
    pub total_folders: usize,
    pub indexed_from_cache: bool,
    pub reconciling: bool,
    pub graph_version: u64,
    pub folders: Vec<VaultTreeFolderEntry>,
    pub notes: Vec<VaultTreeNoteEntry>,
    pub next_offset: Option<usize>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeDeltaNote {
    pub path: String,
    pub relative_path: String,
    pub title: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeDeltaMove {
    pub kind: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeDelta {
    pub vault_path: String,
    pub revision: u64,
    pub graph_version: u64,
    pub kind: String,
    pub added_notes: Vec<VaultTreeDeltaNote>,
    pub removed_paths: Vec<String>,
    pub moved_entries: Vec<VaultTreeDeltaMove>,
    pub added_folders: Vec<String>,
    pub removed_folders: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VaultTreeDeltaDraft {
    pub kind: String,
    pub added_notes: Vec<VaultTreeDeltaNote>,
    pub removed_paths: Vec<String>,
    pub moved_entries: Vec<VaultTreeDeltaMove>,
    pub added_folders: Vec<String>,
    pub removed_folders: Vec<String>,
}

impl VaultTreeDeltaDraft {
    pub fn new(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            ..Default::default()
        }
    }
}

/// Canonical vault root identity used by `vault_folders` and relocation rows.
pub fn vault_root_key(root: &Path) -> String {
    let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    crate::path_util::path_id(&canonical)
}

/// Canonical absolute path spelling for command/event payloads (no `\\?\`).
pub fn normalized_abs(path: &Path) -> String {
    crate::path_util::path_id(path)
}

fn root_separator(root_key: &str) -> char {
    if root_key.contains('\\') {
        '\\'
    } else {
        '/'
    }
}

/// Prefix used to match absolute note paths under `root_key`.
pub fn vault_path_prefix(root_key: &str) -> String {
    let trimmed = root_key.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return root_key.to_string();
    }
    format!("{}{}", trimmed, root_separator(root_key))
}

/// Upper bound for an exclusive range scan over an indexed path prefix.
///
/// For a prefix ending in `/` (`0x2F`) or `\` (`0x5C`), the final character is
/// replaced with the next ASCII scalar (`'0'` or `']'`), so every path sharing
/// the prefix satisfies `id >= prefix AND id < upper` and SQLite can perform a
/// B-tree range seek instead of evaluating `substr(id, ...)` per row.
pub fn prefix_upper_bound(prefix: &str) -> String {
    let mut chars = prefix.chars();
    let Some(last) = chars.next_back() else {
        return String::new();
    };
    let mut out = String::with_capacity(prefix.len());
    out.push_str(chars.as_str());
    match char::from_u32(last as u32 + 1) {
        Some(next) => out.push(next),
        None => out.push(last),
    }
    out
}

const COUNT_VAULT_NOTES_SQL: &str =
    "SELECT count(*) FROM notes WHERE id >= ?1 AND id < ?2";
const FOLDER_NOTES_PAGE_SQL: &str =
    "SELECT id, title, COALESCE(parent_rel,''), mtime_ns, updated_at
     FROM notes
     WHERE parent_rel = ?1 AND id >= ?2 AND id < ?3
     ORDER BY title COLLATE NOCASE, id
     LIMIT ?4 OFFSET ?5";
const FOLDER_NOTES_ALL_SQL: &str =
    "SELECT id, title, COALESCE(parent_rel,''), mtime_ns, updated_at
     FROM notes
     WHERE parent_rel = ?1 AND id >= ?2 AND id < ?3
     ORDER BY title COLLATE NOCASE, id";
/// The rest of the cursor's title, then the later titles. One `>= title`
/// range would walk every earlier note of an equal title for each page.
pub(crate) const FOLDER_NOTES_CURSOR_SQL: &str =
    "SELECT id, title, COALESCE(parent_rel,''), mtime_ns, updated_at
     FROM notes
     WHERE parent_rel = ?1 AND title COLLATE NOCASE = ?4
       AND id >= max(?2, ?5) AND id < ?3 AND +id > ?5
     UNION ALL
     SELECT id, title, COALESCE(parent_rel,''), mtime_ns, updated_at
     FROM notes
     WHERE parent_rel = ?1 AND title COLLATE NOCASE > ?4 AND id >= ?2 AND id < ?3
     ORDER BY title COLLATE NOCASE, id
     LIMIT ?6";

#[derive(Debug, Serialize, Deserialize)]
struct NotesCursor {
    parent: String,
    title: String,
    id: String,
}

fn encode_cursor(parent: &str, title: &str, id: &str) -> String {
    let payload = NotesCursor {
        parent: parent.to_string(),
        title: title.to_string(),
        id: id.to_string(),
    };
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_cursor(raw: &str) -> Result<NotesCursor, String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| "INVALID_INPUT: cursor is not valid".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "INVALID_INPUT: cursor is not valid".to_string())
}

static SNAPSHOT_TOTAL_CACHE: OnceLock<Mutex<HashMap<(String, String, u64, i64), usize>>> =
    OnceLock::new();

fn connection_cache_key(conn: &Connection) -> String {
    match conn.path() {
        Some(path) if !path.is_empty() && path != ":memory:" => path.to_string(),
        _ => format!("mem:{:p}", conn),
    }
}

fn cached_totals(
    conn: &Connection,
    root_key: &str,
    graph_version: u64,
    prefix: &str,
    prefix_upper: &str,
) -> Result<(usize, usize), String> {
    let cache = SNAPSHOT_TOTAL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let changes: i64 = conn
        .query_row("SELECT total_changes()", [], |r| r.get(0))
        .unwrap_or(0);
    let key = (
        connection_cache_key(conn),
        root_key.to_string(),
        graph_version,
        changes,
    );
    let total_notes = if let Ok(guard) = cache.lock() {
        guard.get(&key).copied()
    } else {
        None
    };
    let total_notes = match total_notes {
        Some(total) => total,
        None => {
            let total_notes: i64 = conn
                .query_row(
                    COUNT_VAULT_NOTES_SQL,
                    params![prefix, prefix_upper],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let total = total_notes.max(0) as usize;
            if let Ok(mut guard) = cache.lock() {
                if guard.len() > 256 {
                    guard.clear();
                }
                guard.insert(key, total);
            }
            total
        }
    };
    // Folder rows are few (thousands even at 1M notes) and folder create/delete
    // does not always bump the graph version, so never cache this count.
    let total_folders: i64 = conn
        .query_row(
            "SELECT count(*) FROM vault_folders WHERE vault_root=?1",
            params![root_key],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok((total_notes, total_folders.max(0) as usize))
}

/// Normalizes a vault-relative path to `/`-separated form with no leading or
/// trailing slash. Returns `None` for paths escaping the vault or absolute.
pub fn normalize_relative_path(input: &str) -> Option<String> {
    let normalized = input.trim().replace('\\', "/");
    if normalized.starts_with('/') || crate::path_util::is_windows_absolute(&normalized) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') || part.contains('\0') {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

pub fn relative_slashes(root: &Path, path: &Path) -> Option<String> {
    let rel = crate::path_util::relative_to(root, path)?;
    let text = rel.to_string_lossy().replace('\\', "/");
    Some(text.trim_matches('/').to_string())
}

pub fn relative_slashes_from_key(root_key: &str, abs_path: &str) -> Option<String> {
    let root = crate::path_util::strip_verbatim_str(root_key).replace('\\', "/");
    let abs = crate::path_util::strip_verbatim_str(abs_path).replace('\\', "/");
    let root_trim = root.trim_matches('/');
    let abs_trim = abs.trim_matches('/');
    if root_trim.is_empty() {
        return Some(abs_trim.to_string());
    }
    if abs_trim == root_trim
        || (cfg!(windows) && abs_trim.eq_ignore_ascii_case(root_trim))
    {
        return Some(String::new());
    }
    let prefix = format!("{root_trim}/");
    let candidate = abs_trim.get(..prefix.len())?;
    let matches = if cfg!(windows) {
        candidate.eq_ignore_ascii_case(&prefix)
    } else {
        candidate == prefix
    };
    if matches && abs_trim.len() > prefix.len() {
        Some(abs_trim[prefix.len()..].to_string())
    } else {
        None
    }
}

pub fn parent_rel_of(rel_path: &str) -> String {
    let trimmed = rel_path.trim_matches('/');
    match trimmed.rsplit_once('/') {
        Some((parent, _)) => parent.to_string(),
        None => String::new(),
    }
}

pub fn folder_name_of(rel_path: &str) -> String {
    rel_path
        .trim_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn note_parent_rel(root: &Path, abs_note_path: &str) -> String {
    relative_slashes(root, Path::new(abs_note_path))
        .map(|rel| parent_rel_of(&rel))
        .unwrap_or_default()
}

/// Whether `rel` is `prefix` or descends from it on a component boundary.
pub fn rel_under(rel: &str, prefix: &str) -> bool {
    let rel = rel.trim_matches('/');
    let prefix = prefix.trim_matches('/');
    prefix.is_empty() || rel == prefix || rel.starts_with(&format!("{prefix}/"))
}

/// Ensures every ancestor folder row for `folder_rel` exists, incrementing
/// `direct_folder_count` on each parent for newly created rows. Returns the
/// newly inserted folder relative paths in parent-first order.
pub fn ensure_folder_chain(
    conn: &Connection,
    vault_root: &str,
    folder_rel: &str,
) -> Result<Vec<String>, String> {
    let folder_rel = folder_rel.trim_matches('/').replace('\\', "/");
    if folder_rel.is_empty() {
        return Ok(Vec::new());
    }
    let parts: Vec<&str> = folder_rel.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Ok(Vec::new());
    }
    let mut created = Vec::new();
    for depth in 1..=parts.len() {
        let rel = parts[..depth].join("/");
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1 AND rel_path=?2)",
                params![vault_root, rel],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if exists {
            continue;
        }
        let parent = parent_rel_of(&rel);
        let name = folder_name_of(&rel);
        conn.execute(
            "INSERT INTO vault_folders(vault_root, rel_path, parent_rel, name, direct_folder_count, direct_note_count)
             VALUES (?1, ?2, ?3, ?4, 0, 0)",
            params![vault_root, rel, parent, name],
        )
        .map_err(|e| e.to_string())?;
        if !parent.is_empty() {
            conn.execute(
                "UPDATE vault_folders SET direct_folder_count = direct_folder_count + 1
                 WHERE vault_root=?1 AND rel_path=?2",
                params![vault_root, parent],
            )
            .map_err(|e| e.to_string())?;
        }
        created.push(rel);
    }
    if !created.is_empty() {
        db::note_graph_changed();
    }
    Ok(created)
}

/// Adjusts a folder's direct note count (clamped at zero).
pub fn adjust_folder_note_count(
    conn: &Connection,
    vault_root: &str,
    folder_rel: &str,
    delta: i64,
) -> Result<Vec<String>, String> {
    let folder_rel = folder_rel.trim_matches('/').replace('\\', "/");
    if folder_rel.is_empty() {
        if delta > 0 {
            db::note_graph_changed();
        }
        return Ok(Vec::new());
    }
    let mut created = Vec::new();
    if delta > 0 {
        created = ensure_folder_chain(conn, vault_root, &folder_rel)?;
    }
    conn.execute(
        "UPDATE vault_folders
         SET direct_note_count = MAX(0, direct_note_count + ?3)
         WHERE vault_root=?1 AND rel_path=?2",
        params![vault_root, folder_rel, delta],
    )
    .map_err(|e| e.to_string())?;
    db::note_graph_changed();
    Ok(created)
}

/// Moves one note's direct count between two folders.
pub fn move_folder_note_count(
    conn: &Connection,
    vault_root: &str,
    old_parent: &str,
    new_parent: &str,
) -> Result<(), String> {
    if old_parent != new_parent {
        adjust_folder_note_count(conn, vault_root, old_parent, -1)?;
        adjust_folder_note_count(conn, vault_root, new_parent, 1)?;
    } else {
        ensure_folder_chain(conn, vault_root, new_parent)?;
    }
    Ok(())
}

/// Carries every index row of a folder that moved on disk to its new place.
/// Returns the moved folder relative paths. Safe to repeat.
pub fn move_folder_tree_rows(
    conn: &Connection,
    vault_root: &str,
    old_prefix: &str,
    new_prefix: &str,
    old_rel: &str,
    new_rel: &str,
) -> Result<Vec<String>, String> {
    // One transaction: a move that fails changes no row.
    let tx = db::begin_immediate(conn)?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")
        .map_err(|e| e.to_string())?;
    // The parents are rewritten while the rows still carry their old paths.
    rewrite_notes_parent_rel(&tx, vault_root, old_prefix, new_prefix)?;
    db::rename_folder_paths_in_tx(&tx, old_prefix, new_prefix)?;
    let folders = move_folder_rows(&tx, vault_root, old_rel, new_rel)?;
    tx.commit().map_err(|e| e.to_string())?;
    db::note_graph_changed();
    Ok(folders)
}

/// Writes the row of a note the app itself wrote, in its folder, with that
/// folder's row and count, so no full pass has to find it.
pub(crate) fn place_note(
    conn: &Connection,
    root: &Path,
    vault_id: &str,
    id: &str,
    title: &str,
    aliases: &[String],
) -> Result<(), String> {
    let root_key = vault_root_key(root);
    let parent = note_parent_rel(root, id);
    // One transaction: a repeated call sees the new parent and counts nothing.
    let tx = db::begin_immediate(conn)?;
    let stored: Option<String> = tx
        .query_row("SELECT parent_rel FROM notes WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    // A known note keeps its stat, so the next pass still checks its content.
    let (mtime_ns, size_bytes) = if stored.is_none() {
        stat_for_path(Path::new(id))
    } else {
        (None, None)
    };
    db::upsert_note_with_stat_in_tx(
        &tx,
        id,
        title,
        id,
        aliases,
        mtime_ns,
        size_bytes,
        Some(&parent),
    )?;
    db::set_knowledge_note_stat_in_tx(&tx, vault_id, id, mtime_ns, size_bytes, Some(&parent))?;
    match stored {
        Some(old) => move_folder_note_count(&tx, &root_key, &old, &parent)?,
        None => {
            adjust_folder_note_count(&tx, &root_key, &parent, 1)?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Deletes the row of a note that is gone from disk and takes it off its
/// folder's count.
pub(crate) fn drop_note(conn: &Connection, root: &Path, id: &str) -> Result<(), String> {
    let tx = db::begin_immediate(conn)?;
    let parent: Option<String> = tx
        .query_row("SELECT parent_rel FROM notes WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(parent) = parent {
        crate::topics::mark(&tx, id);
        tx.execute("DELETE FROM notes WHERE id=?1", [id])
            .map_err(|e| e.to_string())?;
        adjust_folder_note_count(&tx, &vault_root_key(root), &parent, -1)?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Rebuilds every `vault_folders` row for a vault from a fresh tree scan.
pub fn rebuild_vault_folders(
    conn: &Connection,
    vault_root: &str,
    folders: &[String],
    note_parents: &[String],
) -> Result<(), String> {
    let mut note_counts: HashMap<String, i64> = HashMap::new();
    for parent in note_parents {
        let norm = parent.replace('\\', "/");
        let norm = norm.trim_matches('/');
        if !norm.is_empty() {
            *note_counts.entry(norm.to_string()).or_insert(0) += 1;
        }
    }
    rebuild_vault_folders_counts(conn, vault_root, folders, &note_counts)
}

/// Same as `rebuild_vault_folders` but takes pre-aggregated direct-note counts
/// per parent folder, so a million-note scan never materializes a parent string
/// per note.
pub fn rebuild_vault_folders_counts(
    conn: &Connection,
    vault_root: &str,
    folders: &[String],
    note_counts: &HashMap<String, i64>,
) -> Result<(), String> {
    rebuild_vault_folders_preserving_subtrees(conn, vault_root, folders, note_counts, &[], None)
}

/// Rebuilds folder rows from a scan while keeping the previous rows under
/// failed/unreadable relative prefixes untouched (including their counts).
pub fn rebuild_vault_folders_preserving_subtrees(
    conn: &Connection,
    vault_root: &str,
    folders: &[String],
    note_counts: &HashMap<String, i64>,
    preserved_prefixes: &[String],
    // `operations::lock_calls()` from before the scan that `folders` came from,
    // or `None` when it was just taken.
    since: Option<usize>,
) -> Result<(), String> {
    let mut preserved: HashMap<String, (i64, i64)> = HashMap::new();
    if !preserved_prefixes.is_empty() {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, direct_folder_count, direct_note_count
                 FROM vault_folders WHERE vault_root=?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_root], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (rel, dfc, dnc) = row.map_err(|e| e.to_string())?;
            if preserved_prefixes
                .iter()
                .any(|prefix| !prefix.is_empty() && rel_under(&rel, prefix))
            {
                preserved.insert(rel, (dfc.max(0), dnc.max(0)));
            }
        }
    }

    let mut all_folders: BTreeSet<String> = BTreeSet::new();
    let add_chain = |all: &mut BTreeSet<String>, value: &str| {
        let norm = value.replace('\\', "/");
        let norm = norm.trim_matches('/');
        if norm.is_empty() {
            return;
        }
        let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty()).collect();
        for depth in 1..=parts.len() {
            all.insert(parts[..depth].join("/"));
        }
    };
    for folder in folders {
        add_chain(&mut all_folders, folder);
    }
    for parent in note_counts.keys() {
        add_chain(&mut all_folders, parent);
    }
    for rel in preserved.keys() {
        add_chain(&mut all_folders, rel);
    }

    let mut folder_counts: HashMap<String, i64> = HashMap::new();
    for folder in &all_folders {
        let parent = parent_rel_of(folder);
        if !parent.is_empty() {
            *folder_counts.entry(parent).or_insert(0) += 1;
        }
    }
    for (rel, (dfc, dnc)) in &preserved {
        folder_counts.insert(rel.clone(), *dfc);
        // Preserved rows keep their old note count, and their own chain is
        // present in `note_counts` override below.
        let _ = dnc;
    }

    let rows: BTreeMap<String, (i64, i64)> = all_folders
        .into_iter()
        .map(|folder| {
            let note_count = preserved
                .get(&folder)
                .map(|(_, dnc)| *dnc)
                .unwrap_or_else(|| note_counts.get(&folder).copied().unwrap_or(0));
            let child_count = folder_counts.get(&folder).copied().unwrap_or(0);
            (folder, (child_count, note_count))
        })
        .collect();
    write_folder_rows(conn, vault_root, rows, since)?;
    db::note_graph_changed();
    Ok(())
}

/// Whether the folder `rel` is on disk, in this spelling.
pub(crate) fn folder_is_there(vault_root: &str, rel: &str) -> bool {
    let root = Path::new(vault_root);
    let path = rel.split('/').fold(root.to_path_buf(), |path, part| path.join(part));
    path.is_dir() && crate::engine::indexer::spelled_on_disk(root, &path).is_none()
}

/// Sets the counts of one folder row from the live rows. True when they were
/// wrong.
pub(crate) fn recount_folder(
    conn: &Connection,
    vault_root: &str,
    rel: &str,
) -> Result<bool, String> {
    let prefix = vault_path_prefix(vault_root);
    let upper = prefix_upper_bound(&prefix);
    let changed = conn
        .prepare_cached(
            "UPDATE vault_folders SET direct_folder_count=live.folders, direct_note_count=live.notes
             FROM (SELECT
                     (SELECT count(*) FROM vault_folders
                      WHERE vault_root=?1 AND parent_rel=?2) AS folders,
                     (SELECT count(*) FROM notes
                      WHERE parent_rel=?2 AND +id >= ?3 AND +id < ?4) AS notes) AS live
             WHERE vault_root=?1 AND rel_path=?2
               AND (direct_folder_count<>live.folders OR direct_note_count<>live.notes)",
        )
        .and_then(|mut stmt| stmt.execute(params![vault_root, rel, prefix, upper]))
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

/// Recounts the folders whose stored counts are not those of the live rows. A
/// pass writes counts from a file list that saves, moves and deletions have
/// overtaken, and a count once wrong stays wrong under their +1 and -1.
///
/// The folders are found without the mutation lock, by one walk of an index,
/// and only those are then counted again under it, a slice at a time. The
/// caller must not hold it. True when a count was wrong.
pub(crate) fn recount_folders(conn: &Connection, vault_root: &str) -> Result<bool, String> {
    use crate::knowledge::operations;
    let sql = |e: rusqlite::Error| e.to_string();
    let prefix = vault_path_prefix(vault_root);
    let upper = prefix_upper_bound(&prefix);
    // `+id` keeps the index on the folders, which the grouping walks.
    let notes: HashMap<String, i64> = conn
        .prepare(
            "SELECT parent_rel, count(*) FROM notes
             WHERE parent_rel IS NOT NULL AND +id >= ?1 AND +id < ?2 GROUP BY parent_rel",
        )
        .map_err(sql)?
        .query_map(params![prefix, upper], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    let rows: Vec<(String, String, i64, i64)> = conn
        .prepare(
            "SELECT rel_path, parent_rel, direct_folder_count, direct_note_count
             FROM vault_folders WHERE vault_root=?1",
        )
        .map_err(sql)?
        .query_map(params![vault_root], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(sql)?
        .collect::<Result<_, _>>()
        .map_err(sql)?;
    let mut folders: HashMap<&str, i64> = HashMap::new();
    for (_, parent, _, _) in &rows {
        *folders.entry(parent.as_str()).or_insert(0) += 1;
    }
    let mut wrong = rows
        .iter()
        .filter(|(rel, _, in_folders, in_notes)| {
            folders.get(rel.as_str()).copied().unwrap_or(0) != *in_folders
                || notes.get(rel).copied().unwrap_or(0) != *in_notes
        })
        .map(|row| row.0.as_str())
        .peekable();
    let mut changed = false;
    while wrong.peek().is_some() {
        let _guard = operations::lock_writable(conn)?;
        let started = Instant::now();
        let tx = db::begin_immediate(conn)?;
        for rel in wrong.by_ref() {
            changed |= recount_folder(&tx, vault_root, rel)?;
            if started.elapsed() >= operations::BATCH_SLICE {
                break;
            }
        }
        tx.commit().map_err(sql)?;
    }
    if changed {
        db::note_graph_changed();
    }
    Ok(changed)
}

/// Makes the folder rows of `vault_root` equal to `wanted`
/// (`rel_path` to folder and note counts), writing only the rows that differ.
///
/// Takes the mutation lock itself, a slice at a time, so the caller must not
/// hold it. A save or folder change can come between two slices, or since the
/// scan: a row is only changed while it still is what was read here, and once
/// someone has taken the lock, no row is added for a directory that is gone or
/// removed for one that is there. The counts written may be old ones;
/// `recount_folders` puts them right.
fn write_folder_rows(
    conn: &Connection,
    vault_root: &str,
    mut wanted: BTreeMap<String, (i64, i64)>,
    since: Option<usize>,
) -> Result<(), String> {
    use crate::knowledge::operations;
    type Counts = Option<(i64, i64)>;
    let calls = since.unwrap_or_else(operations::lock_calls);
    let mut stale: Vec<(String, Counts, Counts)> = Vec::new();
    let mut removed: Vec<(String, Counts, Counts)> = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, parent_rel, name, direct_folder_count, direct_note_count
                 FROM vault_folders WHERE vault_root=?1",
            )
            .map_err(|e| e.to_string())?;
        let mut found = stmt.query(params![vault_root]).map_err(|e| e.to_string())?;
        while let Some(row) = found.next().map_err(|e| e.to_string())? {
            let read = |e: rusqlite::Error| e.to_string();
            let rel: String = row.get(0).map_err(read)?;
            let old = (row.get(3).map_err(read)?, row.get(4).map_err(read)?);
            match wanted.remove(&rel) {
                None => removed.push((rel, Some(old), None)),
                Some(new) => {
                    let parent: String = row.get(1).map_err(read)?;
                    let name: String = row.get(2).map_err(read)?;
                    if new != old || parent != parent_rel_of(&rel) || name != folder_name_of(&rel) {
                        stale.push((rel, Some(old), Some(new)));
                    }
                }
            }
        }
    }
    // Parents are added before their children and removed after them.
    stale.extend(wanted.into_iter().map(|(rel, new)| (rel, None, Some(new))));
    stale.sort();
    removed.sort_by(|a, b| b.cmp(a));
    stale.append(&mut removed);

    let mut changes = stale.into_iter().peekable();
    while changes.peek().is_some() {
        let _guard = operations::lock_writable(conn)?;
        let started = Instant::now();
        let tx = db::begin_immediate(conn)?;
        let someone_acted = since.is_some() || operations::lock_calls() != calls;
        let is_dir = |rel: &str| folder_is_there(vault_root, rel);
        for (rel, old, new) in changes.by_ref() {
            let sql = |e: rusqlite::Error| e.to_string();
            match (old, new) {
                (None, Some((folders, notes))) if !someone_acted || is_dir(&rel) => tx
                    .prepare_cached(
                        "INSERT INTO vault_folders(vault_root, rel_path, parent_rel, name, direct_folder_count, direct_note_count)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO NOTHING",
                    )
                    .and_then(|mut stmt| {
                        stmt.execute(params![
                            vault_root,
                            rel,
                            parent_rel_of(&rel),
                            folder_name_of(&rel),
                            folders,
                            notes
                        ])
                    })
                    .map_err(sql)?,
                (Some((was_folders, was_notes)), Some((folders, notes))) => tx
                    .prepare_cached(
                        "UPDATE vault_folders SET parent_rel=?3, name=?4, direct_folder_count=?5, direct_note_count=?6
                         WHERE vault_root=?1 AND rel_path=?2 AND direct_folder_count=?7 AND direct_note_count=?8",
                    )
                    .and_then(|mut stmt| {
                        stmt.execute(params![
                            vault_root,
                            rel,
                            parent_rel_of(&rel),
                            folder_name_of(&rel),
                            folders,
                            notes,
                            was_folders,
                            was_notes
                        ])
                    })
                    .map_err(sql)?,
                (Some((folders, notes)), None) if !someone_acted || !is_dir(&rel) => tx
                    .prepare_cached(
                        "DELETE FROM vault_folders WHERE vault_root=?1 AND rel_path=?2
                         AND direct_folder_count=?3 AND direct_note_count=?4",
                    )
                    .and_then(|mut stmt| stmt.execute(params![vault_root, rel, folders, notes]))
                    .map_err(sql)?,
                _ => 0,
            };
            if started.elapsed() >= operations::BATCH_SLICE {
                break;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Moves a folder row subtree old -> new, preserving direct counts and updating
/// parent folder child counts. Returns the moved folder relative paths.
pub fn move_folder_rows(
    conn: &Connection,
    vault_root: &str,
    old_rel: &str,
    new_rel: &str,
) -> Result<Vec<String>, String> {
    let old_rel = old_rel.trim_matches('/').replace('\\', "/");
    let new_rel = new_rel.trim_matches('/').replace('\\', "/");
    if old_rel.is_empty() || new_rel.is_empty() || old_rel == new_rel {
        return Ok(Vec::new());
    }
    let child_prefix = format!("{old_rel}/");
    let child_upper = prefix_upper_bound(&child_prefix);
    let rows: Vec<(String, String, String, i64, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, parent_rel, name, direct_folder_count, direct_note_count
                 FROM vault_folders
                 WHERE vault_root=?1
                   AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))
                 ORDER BY rel_path",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![vault_root, old_rel, child_prefix, child_upper],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let old_parent = parent_rel_of(&old_rel);
    let new_parent = parent_rel_of(&new_rel);
    ensure_folder_chain(conn, vault_root, &new_parent)?;
    {
        let mut del = conn
            .prepare("DELETE FROM vault_folders WHERE vault_root=?1 AND rel_path=?2")
            .map_err(|e| e.to_string())?;
        for (rel, _, _, _, _) in &rows {
            del.execute(params![vault_root, rel])
                .map_err(|e| e.to_string())?;
        }
    }
    let mut moved = Vec::new();
    {
        let mut insert = conn
            .prepare(
                "INSERT INTO vault_folders(vault_root, rel_path, parent_rel, name, direct_folder_count, direct_note_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .map_err(|e| e.to_string())?;
        for (rel, _parent, _name, dfc, dnc) in rows {
            let suffix = rel.strip_prefix(&old_rel).unwrap_or("");
            let target = format!("{new_rel}{suffix}");
            let target_parent = parent_rel_of(&target);
            let target_name = folder_name_of(&target);
            insert
                .execute(params![vault_root, target, target_parent, target_name, dfc, dnc])
                .map_err(|e| e.to_string())?;
            moved.push(target);
        }
    }
    if !old_parent.is_empty() {
        conn.execute(
            "UPDATE vault_folders SET direct_folder_count=MAX(0,direct_folder_count-1)
             WHERE vault_root=?1 AND rel_path=?2",
            params![vault_root, old_parent],
        )
        .map_err(|e| e.to_string())?;
    }
    if !new_parent.is_empty() {
        conn.execute(
            "UPDATE vault_folders SET direct_folder_count=direct_folder_count+1
             WHERE vault_root=?1 AND rel_path=?2",
            params![vault_root, new_parent],
        )
        .map_err(|e| e.to_string())?;
    }
    moved.sort();
    db::note_graph_changed();
    Ok(moved)
}

/// Removes a folder subtree from `vault_folders` and decrements its parent's
/// direct folder count. Returns removed relative folder paths.
pub fn remove_folder_rows(
    conn: &Connection,
    vault_root: &str,
    folder_rel: &str,
) -> Result<Vec<String>, String> {
    let folder_rel = folder_rel.trim_matches('/').replace('\\', "/");
    if folder_rel.is_empty() {
        return Ok(Vec::new());
    }
    let child_prefix = format!("{folder_rel}/");
    let child_upper = prefix_upper_bound(&child_prefix);
    let removed: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path FROM vault_folders
                 WHERE vault_root=?1
                   AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(
                params![vault_root, folder_rel, child_prefix, child_upper],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    conn.execute(
        "DELETE FROM vault_folders
         WHERE vault_root=?1
           AND (rel_path=?2 OR (rel_path >= ?3 AND rel_path < ?4))",
        params![vault_root, folder_rel, child_prefix, child_upper],
    )
    .map_err(|e| e.to_string())?;
    let parent = parent_rel_of(&folder_rel);
    if !parent.is_empty() {
        conn.execute(
            "UPDATE vault_folders SET direct_folder_count=MAX(0,direct_folder_count-1)
             WHERE vault_root=?1 AND rel_path=?2",
            params![vault_root, parent],
        )
        .map_err(|e| e.to_string())?;
    }
    db::note_graph_changed();
    Ok(removed)
}

/// Rewrites `notes.parent_rel` for rows under `old_abs_prefix` to their new
/// parent folder after a folder move. Used by synchronous folder renames.
pub fn rewrite_notes_parent_rel(
    conn: &Connection,
    vault_root_key: &str,
    old_abs_prefix: &str,
    new_abs_prefix: &str,
) -> Result<usize, String> {
    let old_prefix = format!("{}", old_abs_prefix.trim_end_matches(['/', '\\']));
    let new_prefix = format!("{}", new_abs_prefix.trim_end_matches(['/', '\\']));
    let sep_char = if old_prefix.contains('\\') { '\\' } else { '/' };
    let old_child = format!("{old_prefix}{sep_char}");
    let old_child_upper = prefix_upper_bound(&old_child);
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, parent_rel FROM notes
                 WHERE id=?1 OR (id >= ?2 AND id < ?3)",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![old_prefix, old_child, old_child_upper], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut updated = 0usize;
    {
        let mut stmt = conn
            .prepare("UPDATE notes SET parent_rel=?2 WHERE id=?1")
            .map_err(|e| e.to_string())?;
        for (id, parent) in rows {
            // Compute the new absolute path of the note and derive its parent.
            let suffix = id
                .strip_prefix(&old_prefix)
                .or_else(|| {
                    let child = format!("{old_prefix}{sep_char}");
                    id.strip_prefix(&child)
                })
                .unwrap_or(&id);
            let suffix = suffix.trim_start_matches(['/', '\\']);
            let new_abs = if suffix.is_empty() {
                new_prefix.clone()
            } else {
                format!("{new_prefix}{sep_char}{suffix}")
            };
            let new_parent = relative_slashes_from_key(vault_root_key, &new_abs)
                .map(|rel| parent_rel_of(&rel))
                .unwrap_or_default();
            if parent != new_parent {
                stmt.execute(params![id, new_parent])
                    .map_err(|e| e.to_string())?;
                updated += 1;
            }
        }
    }
    if updated > 0 {
        db::note_graph_changed();
    }
    Ok(updated)
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ac), Some(bc)) => {
                if ac.is_ascii_digit() && bc.is_ascii_digit() {
                    let mut an = String::new();
                    while let Some(c) = ai.peek().copied() {
                        if c.is_ascii_digit() {
                            an.push(c);
                            ai.next();
                        } else {
                            break;
                        }
                    }
                    let mut bn = String::new();
                    while let Some(c) = bi.peek().copied() {
                        if c.is_ascii_digit() {
                            bn.push(c);
                            bi.next();
                        } else {
                            break;
                        }
                    }
                    let av = an.trim_start_matches('0');
                    let bv = bn.trim_start_matches('0');
                    let ord = av
                        .len()
                        .cmp(&bv.len())
                        .then_with(|| av.cmp(bv))
                        .then_with(|| an.len().cmp(&bn.len()));
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                } else {
                    let alc = ac.to_ascii_lowercase();
                    let blc = bc.to_ascii_lowercase();
                    if alc != blc {
                        return alc.cmp(&blc);
                    }
                    if ac != bc {
                        return ac.cmp(&bc);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

fn note_entry_from_row(
    root: &Path,
    root_key: &str,
    router: &PathRouter,
    id: &str,
    title: &str,
    parent_rel: &str,
    mtime_ns: Option<i64>,
    updated_at: Option<i64>,
) -> Option<(VaultTreeNoteEntry, String)> {
    let raw_rel = relative_slashes(root, Path::new(id))
        .or_else(|| relative_slashes_from_key(root_key, id))
        .unwrap_or_else(|| {
            let file = Path::new(id)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| id.to_string());
            if parent_rel.is_empty() {
                file
            } else {
                format!("{parent_rel}/{file}")
            }
        });
    let logical_rel = router.remap_logical_rel(&raw_rel);
    let logical_parent = parent_rel_of(&logical_rel);
    let abs_path = if logical_rel != raw_rel {
        normalized_abs(&root.join(logical_rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    } else {
        id.to_string()
    };
    let updated = mtime_ns
        .map(|ns| ns / 1_000_000_000)
        .or(updated_at)
        .unwrap_or(0);
    Some((
        VaultTreeNoteEntry {
            path: abs_path,
            relative_path: logical_rel,
            title: title.to_string(),
            updated_at: updated,
        },
        logical_parent,
    ))
}

/// Builds a `VaultTreeSnapshot` from SQLite (no filesystem access).
pub fn snapshot_from_db(
    conn: &Connection,
    root: &Path,
    root_key: &str,
    router: &PathRouter,
    parent_relative_path: &str,
    offset: usize,
    limit: usize,
) -> Result<VaultTreeSnapshot, String> {
    snapshot_from_db_with_cursor(
        conn,
        root,
        root_key,
        router,
        parent_relative_path,
        offset,
        limit,
        None,
    )
}

/// Same as `snapshot_from_db` with an optional keyset cursor on
/// `(title COLLATE NOCASE, id)`. When a cursor is present, `offset` is ignored.
#[allow(clippy::too_many_arguments)]
pub fn snapshot_from_db_with_cursor(
    conn: &Connection,
    root: &Path,
    root_key: &str,
    router: &PathRouter,
    parent_relative_path: &str,
    offset: usize,
    limit: usize,
    cursor: Option<&str>,
) -> Result<VaultTreeSnapshot, String> {
    let limit = limit.clamp(1, 5000);
    let offset = offset;
    let prefix = vault_path_prefix(root_key);
    let prefix_upper = prefix_upper_bound(&prefix);
    let graph_version = db::current_graph_version(Some(conn));
    let (total_notes, total_folders) =
        cached_totals(conn, root_key, graph_version, &prefix, &prefix_upper)?;

    let decoded_cursor = match cursor {
        Some(raw) if !raw.trim().is_empty() => {
            let decoded = decode_cursor(raw.trim())?;
            let expected_parent = parent_relative_path.trim_matches('/');
            if decoded.parent.trim_matches('/') != expected_parent {
                return Err(
                    "INVALID_INPUT: cursor does not match parentRelativePath".to_string(),
                );
            }
            Some(decoded)
        }
        _ => None,
    };
    let using_cursor = decoded_cursor.is_some();

    let mut folders = Vec::new();
    if parent_relative_path.is_empty() && offset == 0 && !using_cursor {
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, parent_rel, name, direct_folder_count, direct_note_count
                 FROM vault_folders WHERE vault_root=?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![root_key], |r| {
                let dfc: i64 = r.get(3)?;
                let dnc: i64 = r.get(4)?;
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    dfc.max(0) as usize,
                    dnc.max(0) as usize,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (raw_rel, _raw_parent, raw_name, dfc, dnc) = row.map_err(|e| e.to_string())?;
            let logical_rel = router.remap_logical_rel(&raw_rel);
            let logical_parent = if logical_rel == raw_rel {
                _raw_parent
            } else {
                parent_rel_of(&logical_rel)
            };
            let logical_name = if logical_rel == raw_rel {
                raw_name
            } else {
                folder_name_of(&logical_rel)
            };
            folders.push(VaultTreeFolderEntry {
                relative_path: logical_rel,
                parent_relative_path: logical_parent,
                name: logical_name,
                direct_folder_count: dfc,
                direct_note_count: dnc,
                direct_item_count: dfc + dnc,
            });
        }
        folders.sort_by(|a, b| natural_cmp(&a.relative_path, &b.relative_path));
    }

    // Parents to query: the requested logical parent plus any legacy parent
    // that active relocation rules remap onto it.
    let mut parents: Vec<String> = vec![parent_relative_path.to_string()];
    for rule in router.active_relocations() {
        if !rel_under(parent_relative_path, &rule.new_rel) {
            continue;
        }
        let suffix = parent_relative_path
            .trim_matches('/')
            .strip_prefix(rule.new_rel.trim_matches('/'))
            .unwrap_or("")
            .trim_start_matches('/');
        let old_parent = if suffix.is_empty() {
            rule.old_rel.clone()
        } else {
            format!("{}/{}", rule.old_rel.trim_matches('/'), suffix)
        };
        if !parents.contains(&old_parent) {
            parents.push(old_parent);
        }
    }

    let mut notes: Vec<VaultTreeNoteEntry> = Vec::new();
    let mut has_more = false;
    let mut next_cursor: Option<String> = None;
    if parents.len() == 1 {
        let parent = &parents[0];
        let fetch_limit = (limit.saturating_add(1)).min(i64::MAX as usize) as i64;
        let mut collected: Vec<(VaultTreeNoteEntry, String, String)> = Vec::new();
        if let Some(cursor) = decoded_cursor.as_ref() {
            let mut stmt = conn
                .prepare(FOLDER_NOTES_CURSOR_SQL)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![
                        parent,
                        prefix,
                        prefix_upper,
                        cursor.title,
                        cursor.id,
                        fetch_limit
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                        ))
                    },
                )
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, title, parent_rel, mtime_ns, updated_at) =
                    row.map_err(|e| e.to_string())?;
                if let Some((entry, logical_parent)) = note_entry_from_row(
                    root, root_key, router, &id, &title, &parent_rel, mtime_ns, updated_at,
                ) {
                    if logical_parent == parent_relative_path {
                        collected.push((entry, id, title));
                    }
                }
            }
        } else {
            let mut stmt = conn
                .prepare(FOLDER_NOTES_PAGE_SQL)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(
                    params![
                        parent,
                        prefix,
                        prefix_upper,
                        fetch_limit,
                        offset.min(i64::MAX as usize) as i64
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                        ))
                    },
                )
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, title, parent_rel, mtime_ns, updated_at) =
                    row.map_err(|e| e.to_string())?;
                if let Some((entry, logical_parent)) = note_entry_from_row(
                    root, root_key, router, &id, &title, &parent_rel, mtime_ns, updated_at,
                ) {
                    if logical_parent == parent_relative_path {
                        collected.push((entry, id, title));
                    }
                }
            }
        }
        if collected.len() > limit {
            has_more = true;
            collected.truncate(limit);
        }
        if has_more {
            if let Some((_, id, title)) = collected.last() {
                next_cursor = Some(encode_cursor(parent_relative_path, title, id));
            }
        }
        notes = collected.into_iter().map(|(entry, _, _)| entry).collect();
    } else {
        let mut seen_ids = HashSet::new();
        let mut all: Vec<(VaultTreeNoteEntry, String, String)> = Vec::new();
        for parent in &parents {
            let mut stmt = conn
                .prepare(FOLDER_NOTES_ALL_SQL)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![parent, prefix, prefix_upper], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, title, parent_rel, mtime_ns, updated_at) =
                    row.map_err(|e| e.to_string())?;
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                if let Some((entry, logical_parent)) = note_entry_from_row(
                    root, root_key, router, &id, &title, &parent_rel, mtime_ns, updated_at,
                ) {
                    if logical_parent == parent_relative_path {
                        all.push((entry, id, title));
                    }
                }
            }
        }
        all.sort_by(|a, b| {
            a.0.title
                .to_lowercase()
                .cmp(&b.0.title.to_lowercase())
                .then_with(|| a.0.path.cmp(&b.0.path))
        });
        if let Some(cursor) = decoded_cursor.as_ref() {
            let c_lower = cursor.title.to_lowercase();
            all.retain(|(entry, _, _)| {
                let t_lower = entry.title.to_lowercase();
                t_lower > c_lower || (t_lower == c_lower && entry.path.as_str() > cursor.id.as_str())
            });
        }
        if using_cursor {
            if all.len() > limit {
                has_more = true;
                all.truncate(limit);
            }
            if has_more {
                if let Some((entry, id, title)) = all.last() {
                    let cursor_id: &str = if entry.path.is_empty() {
                        id.as_str()
                    } else {
                        entry.path.as_str()
                    };
                    next_cursor = Some(encode_cursor(
                        parent_relative_path,
                        title,
                        cursor_id,
                    ));
                }
            }
            notes = all.into_iter().map(|(entry, _, _)| entry).collect();
        } else {
            if all.len() > offset + limit {
                has_more = true;
            }
            let end = (offset + limit).min(all.len());
            if offset < all.len() {
                let slice = &all[offset..end];
                if has_more {
                    if let Some((entry, id, title)) = slice.last() {
                        let cursor_id: &str = if entry.path.is_empty() {
                            id.as_str()
                        } else {
                            entry.path.as_str()
                        };
                        next_cursor = Some(encode_cursor(
                            parent_relative_path,
                            title,
                            cursor_id,
                        ));
                    }
                }
                notes = slice.iter().map(|(entry, _, _)| entry.clone()).collect();
            }
        }
    }

    let next_offset = if has_more {
        Some(if using_cursor {
            offset.saturating_add(notes.len())
        } else {
            offset.saturating_add(limit)
        })
    } else {
        None
    };

    Ok(VaultTreeSnapshot {
        total_notes,
        total_folders,
        indexed_from_cache: true,
        reconciling: false,
        graph_version,
        folders,
        notes,
        next_offset,
        next_cursor,
    })
}

/// Returns `(mtime_ns, size_bytes)` for a file when readable.
pub fn stat_for_path(path: &Path) -> (Option<i64>, Option<i64>) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos().min(i64::MAX as u128) as i64);
            let size = Some(meta.len().min(i64::MAX as u64) as i64);
            (mtime_ns, size)
        }
        Err(_) => (None, None),
    }
}

static DELTA_REVISIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
static DELTA_FALLBACK: AtomicU64 = AtomicU64::new(0);

fn next_delta_revision(conn: Option<&Connection>, vault_key: &str) -> u64 {
    let map = DELTA_REVISIONS.get_or_init(|| Mutex::new(HashMap::new()));
    let db_rev = conn
        .and_then(|c| {
            c.query_row(
                "SELECT revision FROM knowledge_vaults WHERE root=?1",
                params![vault_key],
                |r| r.get::<_, i64>(0),
            )
            .ok()
        })
        .unwrap_or(0)
        .max(0) as u64;
    let fallback = DELTA_FALLBACK.fetch_add(1, Ordering::SeqCst);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let last = guard.get(vault_key).copied().unwrap_or(0);
    let next = last.max(db_rev).saturating_add(1).max(fallback);
    guard.insert(vault_key.to_string(), next);
    next
}

/// Emits `vault-tree-delta` with a monotonically increasing vault tree revision.
pub fn emit_delta(
    app: &AppHandle,
    conn: Option<&Connection>,
    vault_root: &Path,
    vault_key: &str,
    draft: VaultTreeDeltaDraft,
) -> Result<(), String> {
    let revision = next_delta_revision(conn, vault_key);
    let payload = VaultTreeDelta {
        vault_path: normalized_abs(vault_root),
        revision,
        graph_version: db::current_graph_version(conn),
        kind: draft.kind,
        added_notes: draft.added_notes,
        removed_paths: draft.removed_paths,
        moved_entries: draft.moved_entries,
        added_folders: draft.added_folders,
        removed_folders: draft.removed_folders,
    };
    app.emit("vault-tree-delta", payload)
        .map_err(|e| e.to_string())
}

/// Emits a best-effort delta without failing the command.
pub fn emit_delta_best_effort(
    app: &AppHandle,
    conn: Option<&Connection>,
    vault_root: &Path,
    vault_key: &str,
    draft: VaultTreeDeltaDraft,
) {
    let _ = emit_delta(app, conn, vault_root, vault_key, draft);
}

/// Emits the single `vault-tree-resync` used when more than 500 notes changed.
pub fn emit_tree_resync(
    app: &AppHandle,
    conn: Option<&Connection>,
    vault_root: &Path,
    vault_key: &str,
    reason: &str,
) {
    let revision = next_delta_revision(conn, vault_key);
    let payload = crate::scale_events::VaultTreeResync {
        vault_path: normalized_abs(vault_root),
        revision,
        graph_version: db::current_graph_version(conn),
        reason: reason.to_string(),
    };
    let _ = app.emit(crate::scale_events::VAULT_TREE_RESYNC_CHANNEL, payload);
}

fn has_cached_rows(conn: &Connection, root_key: &str) -> Result<bool, String> {
    let prefix = vault_path_prefix(root_key);
    let prefix_upper = prefix_upper_bound(&prefix);
    let has_notes: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notes WHERE id >= ?1 AND id < ?2)",
            params![prefix, prefix_upper],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if has_notes {
        return Ok(true);
    }
    let has_folders: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1)",
            params![root_key],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(has_folders)
}

fn lookup_scope_and_router(
    app: &AppHandle,
) -> Result<(crate::knowledge::Scope, std::sync::Arc<PathRouter>), String> {
    let scope = crate::knowledge::current(app)
        .map_err(|_| "VAULT_CHANGED: Open a vault before loading its tree snapshot.".to_string())?;
    let router = app
        .state::<crate::knowledge::KnowledgeRuntime>()
        .path_router
        .clone();
    Ok((scope, router))
}

const FIRST_INDEX_TASK: &str = "first_index";

/// True while the first index of a vault has started and not completed. A vault
/// without the row was indexed by an older build and counts as complete.
pub(crate) fn first_index_pending(conn: &Connection, vault_id: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM maintenance_state
         WHERE vault_id=?1 AND task=?2 AND state='running')",
        params![vault_id, FIRST_INDEX_TASK],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

pub(crate) fn set_first_index_state(
    conn: &Connection,
    vault_id: &str,
    state: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES (?1,?2,?3,NULL,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
           state=excluded.state, updated_at=excluded.updated_at",
        params![vault_id, FIRST_INDEX_TASK, state],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The last file-stat pass over a whole vault that completed.
#[derive(Clone)]
pub(crate) struct CompletedPass {
    pub generation: String,
    pub finished: std::time::SystemTime,
    pub took: std::time::Duration,
    pub epoch: u64,
}

/// A massive vault is rescanned again once its last pass is this old, or
/// `RESCAN_AGE_FACTOR` times as long as that pass took.
const RESCAN_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(600);
const RESCAN_AGE_FACTOR: u32 = 20;

/// Whether a read of the vault root must start a file-stat pass. Smaller vaults
/// always do. Above `MASSIVE_VAULT_NOTES` a pass costs too much to repeat for
/// nothing, so it needs a reason.
pub(crate) fn rescan_due(
    total_notes: usize,
    explicit: bool,
    watched: bool,
    last: Option<&CompletedPass>,
    generation: &str,
    epoch: u64,
    now: std::time::SystemTime,
) -> bool {
    if total_notes <= crate::engine::indexer::MASSIVE_VAULT_NOTES || explicit || !watched {
        return true;
    }
    let Some(last) = last else {
        return true;
    };
    if last.generation != generation || last.epoch != epoch {
        return true;
    }
    // Wall time, so time asleep counts. A clock set back counts as old.
    now.duration_since(last.finished).map_or(true, |age| {
        age > RESCAN_MIN_AGE.max(last.took.saturating_mul(RESCAN_AGE_FACTOR))
    })
}

/// Per vault root, how often files may have changed without the index being
/// told.
static MISSED_CHANGES: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn missed_changes() -> std::sync::MutexGuard<'static, HashMap<String, u64>> {
    MISSED_CHANGES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The watcher of `root` lost events or stopped, or an app write did not update
/// its tree. Passes over that vault started before this no longer count.
pub(crate) fn note_missed_changes(root: &Path) {
    *missed_changes().entry(vault_root_key(root)).or_default() += 1;
}

pub(crate) fn missed_changes_epoch(root: &Path) -> u64 {
    missed_changes().get(&vault_root_key(root)).copied().unwrap_or(0)
}

/// Releases the reconcile claim on every path out of a run.
struct ReconcileClaim<'a> {
    router: &'a PathRouter,
    key: &'a str,
}

impl Drop for ReconcileClaim<'_> {
    fn drop(&mut self) {
        self.router.release_reconcile(self.key);
    }
}

/// Runs a claimed background index of one vault. `current` is the active scope
/// while it still belongs to that vault. A run overtaken by a vault switch is
/// not reported; it starts again if the same vault is active again by then
/// (A -> B -> A), because the newer activation found the claim taken.
fn drive_reconcile<T>(
    router: &PathRouter,
    key: &str,
    current: impl Fn() -> Option<crate::knowledge::Scope>,
    index: impl Fn() -> Result<T, String>,
    finished: impl FnOnce(Result<T, String>),
) {
    loop {
        let claim = ReconcileClaim { router, key };
        let Some(scope) = current() else {
            return;
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&index))
            .unwrap_or_else(|_| Err("Indexing stopped unexpectedly".into()));
        let superseded = current().is_none_or(|now| now.generation != scope.generation);
        // Released before reporting, so the reads that follow start clean.
        drop(claim);
        if !superseded {
            finished(result);
            return;
        }
        if current().is_none() || !router.claim_reconcile(key) {
            return;
        }
    }
}

/// An index whose vault folder could not be read is a failure, not an empty
/// vault.
fn index_active_vault(
    app: &AppHandle,
    root: &Path,
) -> Result<crate::engine::indexer::IndexOutcome, String> {
    let outcome = crate::engine::indexer::index_vault_incremental(root, app.clone(), None)?;
    if outcome.root_failed {
        return Err("The vault folder could not be read".into());
    }
    Ok(outcome)
}

/// An index pass nobody waits for: after a busy database it runs again, and
/// goes on from the notes it has committed. `tries` counts the runs.
pub(crate) fn index_in_background<T>(
    wanted: &dyn Fn() -> bool,
    tries: &std::cell::Cell<usize>,
    mut index: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    db::retry_busy(wanted, || {
        tries.set(tries.get() + 1);
        index()
    })
}

/// Starts the background index for a claim the caller holds.
fn spawn_claimed_index(app: AppHandle, root: PathBuf, key: String) {
    std::thread::spawn(move || {
        let runtime = app.state::<crate::knowledge::KnowledgeRuntime>();
        let router = runtime.path_router.clone();
        let wanted = || runtime.scope_for(&root).is_ok();
        let tries = std::cell::Cell::new(0);
        drive_reconcile(
            &router,
            &key,
            || runtime.scope_for(&root).ok(),
            || index_in_background(&wanted, &tries, || index_active_vault(&app, &root)),
            |result| {
                let conn = db::init_db(&app).ok();
                match result {
                    Ok(outcome) => {
                        // What an earlier try committed is in no change list.
                        if tries.get() > 1 {
                            emit_tree_resync(&app, conn.as_ref(), &root, &key, "bulk");
                        }
                        emit_reconcile_diff(&app, conn.as_ref(), &root, &key, &outcome);
                        crate::knowledge::jobs::resume_embeddings(app.clone());
                    }
                    Err(error) => {
                        log::error!("Vault index failed: {error}");
                        crate::engine::indexer::emit_index_failure(
                            &app,
                            &root.to_string_lossy(),
                            &error,
                        );
                    }
                }
            },
        );
    });
}

/// The delta entries for notes renamed to another letter case. `None` when a
/// folder was renamed so, which the app has to read the tree again for.
fn moved_note_entries(
    root_key: &str,
    moved: &[(String, String)],
) -> Option<Vec<VaultTreeDeltaMove>> {
    moved
        .iter()
        .map(|(old, new)| {
            let old = relative_slashes_from_key(root_key, old)?;
            let new = relative_slashes_from_key(root_key, new)?;
            (parent_rel_of(&old) == parent_rel_of(&new)).then(|| VaultTreeDeltaMove {
                kind: "note".to_string(),
                old_relative_path: old,
                new_relative_path: new,
            })
        })
        .collect()
}

pub(crate) fn emit_reconcile_diff(
    app: &AppHandle,
    conn: Option<&Connection>,
    root: &Path,
    key: &str,
    outcome: &crate::engine::indexer::IndexOutcome,
) {
    emit_reconcile_diff_reason(app, conn, root, key, outcome, "bulk");
}

pub(crate) fn emit_reconcile_diff_reason(
    app: &AppHandle,
    conn: Option<&Connection>,
    root: &Path,
    key: &str,
    outcome: &crate::engine::indexer::IndexOutcome,
    reason: &str,
) {
    // The app learns the final size of a first index from this re-read, and
    // of folders whose counts were wrong: no change is listed for those.
    if outcome.first_index || outcome.recounted {
        emit_tree_resync(app, conn, root, key, reason);
        return;
    }
    let Some(mut moved) = moved_note_entries(key, &outcome.moved_paths) else {
        emit_tree_resync(app, conn, root, key, reason);
        return;
    };
    if outcome.added_or_changed.is_empty()
        && moved.is_empty()
        && outcome.removed_paths.is_empty()
        && outcome.added_folders.is_empty()
        && outcome.removed_folders.is_empty()
        && outcome.changed_count == 0
        && outcome.removed_count == 0
    {
        return;
    }
    let changed_total = outcome
        .changed_count
        .max(outcome.added_or_changed.len());
    let removed_total = outcome.removed_count.max(outcome.removed_paths.len());
    if changed_total
        .saturating_add(removed_total)
        .saturating_add(moved.len())
        > BULK_RESYNC_THRESHOLD
    {
        emit_tree_resync(app, conn, root, key, reason);
        return;
    }
    const DELTA_NOTE_CHUNK: usize = 5_000;
    let notes: Vec<VaultTreeDeltaNote> = outcome
        .added_or_changed
        .iter()
        .map(|f| VaultTreeDeltaNote {
            path: f.path.clone(),
            relative_path: f.relative_path.replace('\\', "/"),
            title: f.title.clone(),
            updated_at: if f.mtime_ns > 0 {
                f.mtime_ns / 1_000_000_000
            } else {
                (f.updated_at / 1000.0) as i64
            },
        })
        .collect();
    if notes.is_empty() {
        let draft = VaultTreeDeltaDraft {
            kind: "reconciled".to_string(),
            added_notes: Vec::new(),
            removed_paths: outcome.removed_paths.clone(),
            moved_entries: moved,
            added_folders: outcome.added_folders.clone(),
            removed_folders: outcome.removed_folders.clone(),
        };
        emit_delta_best_effort(app, conn, root, key, draft);
        return;
    }
    let total_chunks = notes.chunks(DELTA_NOTE_CHUNK).len();
    for (index, chunk) in notes.chunks(DELTA_NOTE_CHUNK).enumerate() {
        let draft = VaultTreeDeltaDraft {
            kind: "reconciled".to_string(),
            added_notes: chunk.to_vec(),
            removed_paths: if index + 1 == total_chunks {
                outcome.removed_paths.clone()
            } else {
                Vec::new()
            },
            // After the notes they rename, which may be in any chunk.
            moved_entries: if index + 1 == total_chunks {
                std::mem::take(&mut moved)
            } else {
                Vec::new()
            },
            added_folders: if index == 0 {
                outcome.added_folders.clone()
            } else {
                Vec::new()
            },
            removed_folders: if index + 1 == total_chunks {
                outcome.removed_folders.clone()
            } else {
                Vec::new()
            },
        };
        emit_delta_best_effort(app, conn, root, key, draft);
    }
}

#[tauri::command]
pub async fn get_vault_tree_snapshot(
    app: AppHandle,
    vault_path: String,
    parent_relative_path: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    cursor: Option<String>,
    rescan: Option<bool>,
) -> Result<VaultTreeSnapshot, String> {
    // Off the main thread: counting a large vault or indexing a small one for
    // the first time must not freeze the window.
    tauri::async_runtime::spawn_blocking(move || {
        let rescan = rescan.unwrap_or(false);
        read_tree_snapshot(app, vault_path, parent_relative_path, offset, limit, cursor, rescan)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Whether the watcher is running on `root`.
fn is_watched(app: &AppHandle, root: &Path) -> bool {
    app.try_state::<crate::AppState>().is_some_and(|state| {
        state
            .watcher_path
            .lock()
            .ok()
            .and_then(|path| path.clone())
            .is_some_and(|path| crate::path_util::same_root(Path::new(&path), root))
    })
}

fn read_tree_snapshot(
    app: AppHandle,
    vault_path: String,
    parent_relative_path: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    cursor: Option<String>,
    rescan: bool,
) -> Result<VaultTreeSnapshot, String> {
    let vault_path = vault_path.trim().to_string();
    if vault_path.is_empty() {
        return Err("INVALID_INPUT: vaultPath is required".into());
    }
    let (scope, router) = lookup_scope_and_router(&app)?;
    let requested_key = crate::path_util::compare_key(
        &crate::path_util::path_id(Path::new(&vault_path)),
    );
    let active_key = crate::path_util::compare_key(
        &crate::path_util::path_id(&scope.root),
    );
    if requested_key != active_key {
        return Err(
            "VAULT_CHANGED: The requested vaultPath does not match the active vault.".into(),
        );
    }
    let parent = match parent_relative_path.as_deref() {
        Some(raw) if !raw.trim().is_empty() => normalize_relative_path(raw)
            .ok_or_else(|| "INVALID_INPUT: parentRelativePath must be a vault-relative folder path".to_string())?,
        _ => String::new(),
    };
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(500).clamp(1, 5000);
    let conn = db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
    let root_key = vault_root_key(&scope.root);
    let cached = has_cached_rows(&conn, &root_key).map_err(|e| format!("STORAGE_ERROR: {e}"))?;

    if !cached {
        let root = scope.root.clone();
        let small = crate::engine::indexer::count_markdown_capped(&root, 501) <= 500;
        if small {
            index_active_vault(&app, &root)?;
            crate::knowledge::jobs::resume_embeddings(app.clone());
            let folder_fallback = db::init_db(&app)
                .ok()
                .and_then(|c| snapshot_from_db(&c, &root, &root_key, &router, &parent, offset, limit).ok())
                .unwrap_or(VaultTreeSnapshot {
                    total_notes: 0,
                    total_folders: 0,
                    indexed_from_cache: true,
                    reconciling: false,
                    graph_version: db::current_graph_version(Some(&conn)),
                    folders: Vec::new(),
                    notes: Vec::new(),
                    next_offset: None,
                    next_cursor: None,
                });
            let mut snapshot = folder_fallback;
            snapshot.indexed_from_cache = true;
            return Ok(snapshot);
        }
        if router.claim_reconcile(&root_key) {
            // Before the thread starts, so no read can see rows without it.
            set_first_index_state(&conn, &scope.vault_id, "running")
                .map_err(|e| format!("STORAGE_ERROR: {e}"))?;
            spawn_claimed_index(app.clone(), root, root_key.clone());
        }
        return Ok(VaultTreeSnapshot {
            total_notes: 0,
            total_folders: 0,
            indexed_from_cache: false,
            reconciling: true,
            graph_version: db::current_graph_version(Some(&conn)),
            folders: Vec::new(),
            notes: Vec::new(),
            next_offset: None,
            next_cursor: None,
        });
    }

    let mut snapshot = snapshot_from_db_with_cursor(
        &conn,
        &scope.root,
        &root_key,
        &router,
        &parent,
        offset,
        limit,
        cursor.as_deref(),
    )
    .map_err(|e| {
        if e.starts_with("INVALID_INPUT:") {
            e
        } else {
            format!("STORAGE_ERROR: {e}")
        }
    })?;
    // Rows of an unfinished first index are only part of the vault.
    let pending = first_index_pending(&conn, &scope.vault_id);
    snapshot.indexed_from_cache = !pending;
    if parent.is_empty() && offset == 0 && cursor.is_none() {
        let due = pending
            || rescan_due(
                snapshot.total_notes,
                rescan,
                is_watched(&app, &scope.root),
                router.completed_pass(&root_key).as_ref(),
                &scope.generation,
                missed_changes_epoch(&scope.root),
                std::time::SystemTime::now(),
            );
        let claimed = due && router.claim_reconcile(&root_key);
        if claimed {
            spawn_claimed_index(app.clone(), scope.root.clone(), root_key.clone());
        }
        snapshot.reconciling = claimed || router.is_reconciling(&root_key);
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_scope(generation: u32) -> crate::knowledge::Scope {
        crate::knowledge::Scope {
            vault_id: "v".into(),
            root: PathBuf::from("/a"),
            generation: generation.to_string(),
        }
    }

    #[test]
    fn a_massive_vault_is_only_rescanned_when_something_calls_for_it() {
        use std::time::{Duration, SystemTime};
        const BIG: usize = crate::engine::indexer::MASSIVE_VAULT_NOTES + 1;
        let now = SystemTime::now();
        let pass = |age: u64, took: u64| CompletedPass {
            generation: "g".into(),
            finished: now - Duration::from_secs(age),
            took: Duration::from_secs(took),
            epoch: 7,
        };
        let due = |total, explicit, watched, last: Option<&CompletedPass>, generation: &str, epoch| {
            rescan_due(total, explicit, watched, last, generation, epoch, now)
        };
        let recent = pass(30, 5);
        assert!(!due(BIG, false, true, Some(&recent), "g", 7));
        // Smaller vaults rescan on every root read, as before.
        assert!(due(BIG - 1, false, true, Some(&recent), "g", 7));
        assert!(due(BIG, false, true, None, "g", 7), "no pass yet");
        assert!(due(BIG, false, true, Some(&recent), "newer", 7), "new activation");
        assert!(due(BIG, true, true, Some(&recent), "g", 7), "refresh");
        assert!(due(BIG, false, false, Some(&recent), "g", 7), "watcher off");
        assert!(due(BIG, false, true, Some(&recent), "g", 8), "missed events");
        // Older than max(10 minutes, 20 x its duration).
        assert!(!due(BIG, false, true, Some(&pass(599, 5)), "g", 7));
        assert!(due(BIG, false, true, Some(&pass(601, 5)), "g", 7));
        assert!(!due(BIG, false, true, Some(&pass(1999, 100)), "g", 7));
        assert!(due(BIG, false, true, Some(&pass(2001, 100)), "g", 7));
    }

    #[test]
    fn missed_changes_of_one_vault_do_not_mark_another() {
        let (a, b) = (Path::new("/missed/a"), Path::new("/missed/b"));
        note_missed_changes(a);
        assert_eq!((missed_changes_epoch(a), missed_changes_epoch(b)), (1, 0));
    }

    #[test]
    fn a_failed_or_panicking_background_index_releases_the_claim_and_reports() {
        let router = PathRouter::default();
        for panics in [false, true] {
            assert!(router.claim_reconcile("a"));
            let mut reported = None;
            drive_reconcile::<()>(
                &router,
                "a",
                || Some(test_scope(1)),
                || {
                    assert!(!panics, "boom");
                    Err("disk gone".into())
                },
                |result| reported = Some(result),
            );
            assert!(reported.unwrap().is_err());
            assert!(!router.is_reconciling("a"));
        }
    }

    #[test]
    fn an_index_overtaken_by_a_switch_is_silent_and_reruns_when_the_vault_is_back() {
        use std::cell::Cell;
        let router = PathRouter::default();
        // Left for another vault: stop, report nothing.
        let active = Cell::new(Some(1));
        assert!(router.claim_reconcile("a"));
        drive_reconcile(
            &router,
            "a",
            || active.get().map(test_scope),
            || {
                active.set(None);
                Err::<(), String>("VAULT_CHANGED".into())
            },
            |_| panic!("a superseded run must not report"),
        );
        assert!(!router.is_reconciling("a"));
        // A -> B -> A during the run: one more run, then one report.
        let active = Cell::new(Some(1));
        let runs = Cell::new(0);
        let mut reports = 0;
        assert!(router.claim_reconcile("a"));
        drive_reconcile(
            &router,
            "a",
            || active.get().map(test_scope),
            || {
                runs.set(runs.get() + 1);
                active.set(Some(3));
                Ok(())
            },
            |_| reports += 1,
        );
        assert_eq!((runs.get(), reports), (2, 1));
        assert!(!router.is_reconciling("a"));
    }

    /// `cargo test --release open_and_first_page_scale -- --ignored --nocapture`
    #[test]
    fn a_large_folder_tree_is_written_in_slices_that_let_saves_in() {
        const FOLDERS: usize = 6000;
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
        let root_key = vault_root_key(&root);
        let folders: Vec<String> = (0..FOLDERS).map(|i| format!("f{i:05}")).collect();
        for folder in &folders {
            std::fs::create_dir(root.join(folder)).unwrap();
        }
        let database = db::Database::open(&data.path().join("prism.db")).unwrap();
        let reader = db::Database::open(&data.path().join("prism.db")).unwrap();
        database
            .conn
            .execute(
                "INSERT INTO vault_folders(vault_root,rel_path,parent_rel,name,direct_folder_count,direct_note_count)
                 VALUES(?1,'f00000','','f00000',0,7), (?1,'gone','','gone',0,1)",
                params![root_key],
            )
            .unwrap();
        let counts = HashMap::from([("f00000".to_string(), 2_i64)]);
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut removed_midway = false;
        std::thread::scope(|threads| {
            let (root_key_, folders_, counts_, done_) = (&root_key, &folders, &counts, &done);
            threads.spawn(move || {
                rebuild_vault_folders_preserving_subtrees(
                    &database.conn,
                    root_key_,
                    folders_,
                    counts_,
                    &[],
                    None,
                ).unwrap();
                done_.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let guard = crate::knowledge::operations::lock().unwrap();
                let written: usize = reader
                    .conn
                    .query_row(
                        "SELECT count(*) FROM vault_folders WHERE vault_root=?1 AND rel_path>='f' AND rel_path<'g'",
                        params![root_key],
                        |r| r.get(0),
                    )
                    .unwrap();
                if !removed_midway && written > 1 && written < FOLDERS {
                    // The user removes a folder that is not written yet.
                    std::fs::remove_dir(root.join(&folders[FOLDERS - 1])).unwrap();
                    removed_midway = true;
                }
                drop(guard);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        assert!(removed_midway, "the lock was never free while the tree was half written");
        let rows: Vec<(String, i64)> = reader
            .conn
            .prepare("SELECT rel_path, direct_note_count FROM vault_folders WHERE vault_root=?1 ORDER BY rel_path")
            .unwrap()
            .query_map(params![root_key], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let expected: Vec<(String, i64)> = folders[..FOLDERS - 1]
            .iter()
            .map(|folder| (folder.clone(), counts.get(folder).copied().unwrap_or(0)))
            .collect();
        assert_eq!(rows, expected);
    }

    #[test]
    #[ignore = "builds a 100,000 note database"]
    fn open_and_first_page_scale() {
        const NOTES: usize = 100_000;
        let dir = tempfile::tempdir().unwrap();
        let root = crate::path_util::resolve_vault_root(dir.path()).unwrap();
        let db_path = root.join("scale.db");
        let root_key = vault_root_key(&root);
        let prefix = vault_path_prefix(&root_key);
        {
            let database = db::Database::open(&db_path).unwrap();
            let c = &database.conn;
            let id = crate::knowledge::vault(c, &root).unwrap();
            c.execute_batch("BEGIN").unwrap();
            let series = "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i+1 < ?1)";
            // 2,000 notes in the root, the rest in 1,000 folders.
            c.execute(
                &format!("{series} INSERT INTO notes(id,title,path,updated_at,mtime_ns,size_bytes,parent_rel)
                    SELECT ?2 || printf('n%07d.md', i), printf('Note %07d', i), ?2 || printf('n%07d.md', i), 0, 1, 1,
                           CASE WHEN i < 2000 THEN '' ELSE printf('F%04d', i % 1000) END FROM n"),
                params![NOTES as i64, prefix],
            )
            .unwrap();
            c.execute(
                &format!("{series} INSERT INTO knowledge_notes(id,vault_id,path,title,hash,revision)
                    SELECT printf('k%07d', i), ?2, ?3 || printf('n%07d.md', i), printf('Note %07d', i), 'h', 1 FROM n"),
                params![NOTES as i64, id, prefix],
            )
            .unwrap();
            c.execute(
                &format!("{series} INSERT INTO vault_folders(vault_root,rel_path,parent_rel,name,direct_folder_count,direct_note_count)
                    SELECT ?2, printf('F%04d', i), '', printf('F%04d', i), 0, 98 FROM n"),
                params![1000, root_key],
            )
            .unwrap();
            c.execute_batch("COMMIT").unwrap();
        }
        let router = PathRouter::default();
        for run in ["first", "warm"] {
            let started = std::time::Instant::now();
            let database = db::Database::open(&db_path).unwrap();
            let (_, legacy) = crate::knowledge::prepare_activation(&database.conn, root.clone(), None).unwrap();
            let opened = started.elapsed();
            assert!(has_cached_rows(&database.conn, &root_key).unwrap());
            let page = snapshot_from_db(&database.conn, &root, &root_key, &router, "", 0, 500).unwrap();
            assert_eq!((page.total_notes, page.notes.len()), (NOTES, 500));
            println!("{run}: open {opened:?}, open + first page {:?} (legacy tag pass pending: {legacy})", started.elapsed());
            assert!(started.elapsed().as_secs_f64() < if cfg!(debug_assertions) { 15.0 } else { 1.5 });
        }
    }

    #[test]
    fn snapshot_serves_folders_counts_and_paged_notes_from_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("Folder/Empty")).unwrap();
        std::fs::create_dir_all(root.join(".prism")).unwrap();
        std::fs::write(root.join(".prism/hidden.md"), "hidden").unwrap();
        std::fs::write(root.join("A.md"), "# A").unwrap();
        std::fs::write(root.join("B.md"), "# B").unwrap();
        std::fs::write(root.join("Folder/Note.md"), "# Note").unwrap();
        std::fs::write(root.join("Folder/Empty/Inner.md"), "# Inner").unwrap();

        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, &database.conn, &scope, None).unwrap();
        let root_key = vault_root_key(&root);
        let router = PathRouter::default();

        let snapshot = snapshot_from_db(
            &database.conn,
            &root,
            &root_key,
            &router,
            "",
            0,
            10,
        )
        .unwrap();
        assert_eq!(snapshot.total_notes, 4);
        assert_eq!(snapshot.total_folders, 2);
        assert!(snapshot.indexed_from_cache);
        assert!(snapshot.graph_version > 0);
        let folder_paths: Vec<&str> = snapshot
            .folders
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect();
        assert_eq!(folder_paths, vec!["Folder", "Folder/Empty"]);
        let folder = snapshot
            .folders
            .iter()
            .find(|f| f.relative_path == "Folder")
            .unwrap();
        assert_eq!(folder.parent_relative_path, "");
        assert_eq!(folder.name, "Folder");
        assert_eq!(folder.direct_folder_count, 1);
        assert_eq!(folder.direct_note_count, 1);
        assert_eq!(folder.direct_item_count, 2);
        assert_eq!(snapshot.notes.len(), 2);
        assert!(snapshot.notes.iter().all(|n| !n.relative_path.contains('/')));
        assert!(snapshot.next_offset.is_none());

        // Paged notes + child folder query omits folders.
        let page = snapshot_from_db(&database.conn, &root, &root_key, &router, "", 0, 1).unwrap();
        assert_eq!(page.notes.len(), 1);
        assert_eq!(page.next_offset, Some(1));
        let page2 = snapshot_from_db(&database.conn, &root, &root_key, &router, "", 1, 1).unwrap();
        assert_eq!(page2.notes.len(), 1);
        assert!(page2.next_offset.is_none());
        let child = snapshot_from_db(&database.conn, &root, &root_key, &router, "Folder", 0, 10)
            .unwrap();
        assert!(child.folders.is_empty());
        assert_eq!(child.notes.len(), 1);
        assert_eq!(child.notes[0].relative_path, "Folder/Note.md");
    }

    #[test]
    fn prefix_upper_bound_increments_final_separator() {
        assert_eq!(prefix_upper_bound("/vault/"), "/vault0");
        assert_eq!(prefix_upper_bound(r"C:\vault\"), r"C:\vault]");
        assert_eq!(prefix_upper_bound("a/"), "a0");
    }

    #[test]
    fn snapshot_queries_use_index_range_seek_without_scan_or_filesort() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let plan_for = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> String {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let rows = stmt
                .query_map(p, |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            rows.join("\n")
        };

        let paged = plan_for(
            FOLDER_NOTES_PAGE_SQL,
            &[&"Sub", &"/scale-vault/", &"/scale-vault0", &10i64, &0i64],
        );
        let paged_upper = paged.to_uppercase();
        assert!(
            paged_upper.contains("SEARCH NOTES USING INDEX"),
            "folder page must use an index seek: {paged}"
        );
        assert!(
            !paged_upper.contains("SCAN NOTES"),
            "folder page must not scan notes: {paged}"
        );
        assert!(
            !paged_upper.contains("USE TEMP B-TREE FOR ORDER BY"),
            "folder page must not filesort: {paged}"
        );

        let total = plan_for(COUNT_VAULT_NOTES_SQL, &[&"/scale-vault/", &"/scale-vault0"]);
        let total_upper = total.to_uppercase();
        assert!(
            total_upper.contains("SEARCH NOTES USING"),
            "note count must use an index range seek: {total}"
        );
        assert!(
            !total_upper.contains("SCAN NOTES"),
            "note count must not scan notes: {total}"
        );

        let index_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_notes_parent_rel'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let compact = index_sql
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("");
        assert!(
            compact.contains("parent_rel,titlecollatenocase,id"),
            "unexpected idx_notes_parent_rel: {index_sql}"
        );
        let id_index: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_notes_id_nocase'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(id_index.to_uppercase().contains("COLLATE NOCASE"), "{id_index}");
    }

    #[test]
    fn snapshot_cursor_pages_stay_stable_when_notes_are_added_between_pages() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for title in ["A", "B", "C", "D"] {
            std::fs::write(root.join(format!("{title}.md")), format!("# {title}")).unwrap();
        }
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let vault_id = crate::knowledge::vault(conn, &root).unwrap();
        let scope = crate::knowledge::Scope {
            vault_id,
            root: root.clone(),
            generation: "test".into(),
        };
        crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None).unwrap();
        let root_key = vault_root_key(&root);
        let router = PathRouter::default();

        let first = snapshot_from_db_with_cursor(
            conn, &root, &root_key, &router, "", 0, 2, None,
        )
        .unwrap();
        let first_titles: Vec<String> = first.notes.iter().map(|n| n.title.clone()).collect();
        assert_eq!(first_titles, vec!["A", "B"]);
        let cursor = first.next_cursor.clone().expect("first page has a cursor");
        assert_eq!(first.next_offset, Some(2));

        // Insert a note that sorts between the cursor and later pages.
        let added_path = crate::path_util::path_id(&root.join("BB.md"));
        std::fs::write(root.join("BB.md"), "# BB").unwrap();
        db::upsert_note_with_stat(
            conn,
            &added_path,
            "BB",
            &added_path,
            &[],
            Some(1),
            Some(5),
            Some(""),
        )
        .unwrap();
        db::note_graph_changed();

        let mut seen: Vec<String> = first_titles.clone();
        let mut next = Some(cursor);
        while let Some(cursor) = next {
            let page = snapshot_from_db_with_cursor(
                conn,
                &root,
                &root_key,
                &router,
                "",
                0,
                2,
                Some(&cursor),
            )
            .unwrap();
            for note in &page.notes {
                assert!(
                    !seen.contains(&note.title),
                    "note {} repeated across cursor pages",
                    note.title
                );
                seen.push(note.title.clone());
            }
            next = page.next_cursor;
        }
        for title in ["A", "B", "C", "D"] {
            assert_eq!(
                seen.iter().filter(|t| t.as_str() == title).count(),
                1,
                "original note {title} must appear exactly once: {seen:?}"
            );
        }
        assert!(seen.contains(&"BB".to_string()), "{seen:?}");
    }

    #[test]
    fn snapshot_cursor_query_uses_index_seek_without_scan_or_filesort() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {FOLDER_NOTES_CURSOR_SQL}"))
            .unwrap();
        let plan = stmt
            .query_map(
                params!["", "/vault/", "/vault0", "B", "/vault/B.md", 10i64],
                |r| r.get::<_, String>(3),
            )
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .join("\n");
        let upper = plan.to_uppercase();
        assert!(upper.contains("SEARCH NOTES USING"), "cursor page must seek: {plan}");
        assert!(
            plan.to_lowercase().contains("title>"),
            "cursor page must seek on title, not just parent_rel: {plan}"
        );
        assert!(!upper.contains("SCAN NOTES"), "cursor page must not scan: {plan}");
        assert!(
            !upper.contains("USE TEMP B-TREE FOR ORDER BY"),
            "cursor page must not filesort: {plan}"
        );
    }

    #[test]
    fn snapshot_folder_total_reflects_external_folder_row_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("index.db");
        let database = db::Database::open(&db_path).unwrap();
        let other = db::Database::open(&db_path).unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let root_key = vault_root_key(&root);
        let router = PathRouter::default();
        let first = snapshot_from_db(
            &database.conn,
            &root,
            &root_key,
            &router,
            "",
            0,
            10,
        )
        .unwrap();
        assert_eq!(first.total_folders, 0);
        other
            .conn
            .execute(
                "INSERT INTO vault_folders(vault_root,rel_path,parent_rel,name,direct_folder_count,direct_note_count)
                 VALUES (?1,'New','','New',0,0)",
                params![root_key],
            )
            .unwrap();
        let second = snapshot_from_db(
            &database.conn,
            &root,
            &root_key,
            &router,
            "",
            0,
            10,
        )
        .unwrap();
        assert_eq!(
            second.total_folders, 1,
            "folder count must not be stale after external folder row change"
        );
    }

    #[test]
    fn folder_count_helpers_handle_chain_move_and_remove() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let key = "/vault";
        let created = ensure_folder_chain(conn, key, "A/B/C").unwrap();
        assert_eq!(created, vec!["A", "A/B", "A/B/C"]);
        ensure_folder_chain(conn, key, "A/B/C").unwrap();
        let counts = |rel: &str| -> (i64, i64) {
            conn.query_row(
                "SELECT direct_folder_count, direct_note_count FROM vault_folders
                 WHERE vault_root=?1 AND rel_path=?2",
                params![key, rel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(counts("A"), (1, 0));
        assert_eq!(counts("A/B"), (1, 0));
        assert_eq!(adjust_folder_note_count(conn, key, "A/B/C", 1).unwrap(), Vec::<String>::new());
        assert_eq!(counts("A/B/C").1, 1);
        assert_eq!(adjust_folder_note_count(conn, key, "A/B/C", -1).unwrap(), Vec::<String>::new());
        assert_eq!(counts("A/B/C").1, 0);

        let moved = move_folder_rows(conn, key, "A/B", "X/Y").unwrap();
        assert_eq!(moved, vec!["X/Y", "X/Y/C"]);
        assert_eq!(counts("A").0, 0);
        assert_eq!(counts("X/Y").0, 1);
        assert_eq!(counts("X").0, 1);
        let removed = remove_folder_rows(conn, key, "X/Y").unwrap();
        assert_eq!(removed.len(), 2);
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM vault_folders WHERE vault_root=?1 AND rel_path='X/Y')",
                params![key],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!exists);
        // Moving a folder into itself is rejected at the relocation layer; helper
        // remove cleans up remaining X row's child count.
        assert_eq!(counts("X").0, 0);
    }

    #[test]
    fn a_first_index_survives_a_locked_database() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for i in 0..5 {
            std::fs::write(root.join(format!("n{i}.md")), "@tag").unwrap();
        }
        let file = root.join(".test.sqlite");
        let database = crate::db::Database::open(&file).unwrap();
        let conn = &database.conn;
        let scope = crate::knowledge::Scope {
            vault_id: crate::knowledge::vault(conn, &root).unwrap(),
            root: root.clone(),
            generation: "g".into(),
        };
        let other = rusqlite::Connection::open(&file).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(20)).unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        });
        let tries = std::cell::Cell::new(0);
        index_in_background(&|| true, &tries, || {
            crate::engine::indexer::index_vault_with_conn(&root, conn, &scope, None)
        })
        .unwrap();
        holder.join().unwrap();
        assert!(tries.get() > 1, "the database was not busy");
        let notes: i64 = conn
            .query_row("SELECT count(*) FROM tags", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 5);
        assert!(!first_index_pending(conn, &scope.vault_id));
    }

    #[test]
    fn a_case_rename_is_a_move_in_the_delta_unless_a_folder_changed() {
        let key = if cfg!(windows) { r"C:\vault" } else { "/vault" };
        let at = |rel: &str| {
            format!("{key}{0}{1}", std::path::MAIN_SEPARATOR, rel.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        let moved = moved_note_entries(key, &[(at("A/Note.md"), at("A/note.md"))]).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].old_relative_path, "A/Note.md");
        assert_eq!(moved[0].new_relative_path, "A/note.md");
        assert!(moved_note_entries(key, &[(at("A/Note.md"), at("a/Note.md"))]).is_none());
    }
}

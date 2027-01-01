//! Canonical wikilink/note-reference resolution and accurate graph assembly.
//!
//! Resolution priority (shared by `get_graph` and `resolve_note_refs`):
//! 1. exact vault-relative path with or without `.md`
//! 2. exact path resolved relative to the source note's folder (`..` aware)
//! 3. vault-relative suffix path when the target contains `/`
//! 4. title match (same folder / nearest common-ancestor folder tie-breaker)
//! 5. YAML alias match (same tie-breaker)
//! 6. uncreated ghost target

use crate::knowledge::{derived_data_stale, edge_targets_ready, link_target_key};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::db::{GraphLinkMeta, GraphNodeMeta, GraphPayload};
use crate::relocation::PathRouter;
use crate::vault_tree::{parent_rel_of, relative_slashes, relative_slashes_from_key, vault_root_key};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedNoteRef {
    pub query: String,
    pub exists: bool,
    pub path: String,
    pub relative_path: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteEntry {
    /// Stored knowledge/legacy note id (UUID for knowledge notes, path for legacy).
    pub id: String,
    /// Stored absolute path spelling (used to match raw link sources).
    pub stored_abs_path: String,
    /// Canonical vault-relative path with `/` separators (logical destination).
    pub rel_path: String,
    /// Normalized absolute path for output payloads (no `\\?\`).
    pub abs_path: String,
    pub title: String,
    pub aliases: Vec<String>,
}

/// Cleans a raw wikilink/markdown target: strips `#anchor` and `|alias`, trims,
/// normalizes `\` to `/`, strips leading `./` or `/`, and normalizes markdown
/// extensions. Returns an empty string when nothing remains.
pub fn clean_ref_target(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(inner) = s.strip_prefix("[[").and_then(|v| v.strip_suffix("]]")) {
        s = inner.trim();
    }
    if let Some(inner) = s.strip_prefix('<').and_then(|v| v.strip_suffix('>')) {
        s = inner.trim();
    }
    let before_pipe = s.split('|').next().unwrap_or(s);
    let before_hash = before_pipe.split('#').next().unwrap_or(before_pipe);
    let mut normalized = before_hash.trim().replace('\\', "/");
    loop {
        if let Some(rest) = normalized.strip_prefix("./") {
            normalized = rest.to_string();
            continue;
        }
        if let Some(rest) = normalized.strip_prefix('/') {
            normalized = rest.to_string();
            continue;
        }
        break;
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let mut out = parts.join("/");
    if out.to_lowercase().ends_with(".markdown") {
        out.truncate(out.len() - ".markdown".len());
        out.push_str(".md");
    }
    out
}

fn strip_md_ext(rel: &str) -> String {
    let lower = rel.to_lowercase();
    if lower.ends_with(".md") {
        rel[..rel.len() - 3].to_string()
    } else if lower.ends_with(".markdown") {
        rel[..rel.len() - 9].to_string()
    } else {
        rel.to_string()
    }
}

pub fn join_relative_dir(from_dir: &str, target: &str) -> String {
    let mut parts: Vec<String> = from_dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(str::to_string)
        .collect();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    parts.join("/")
}

fn folder_parts(rel_path: &str) -> Vec<String> {
    parent_rel_of(rel_path)
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_lowercase())
        .collect()
}

/// Number of folder hops from `from_dir` to a candidate's parent folder via
/// their lowest common ancestor (0 means same folder).
pub fn folder_distance(from_dir: &str, candidate_rel: &str) -> usize {
    let from: Vec<String> = from_dir
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_lowercase())
        .collect();
    let cand = folder_parts(candidate_rel);
    let mut lca = 0usize;
    while lca < from.len() && lca < cand.len() && from[lca] == cand[lca] {
        lca += 1;
    }
    (from.len() - lca) + (cand.len() - lca)
}

fn pick_candidate(entries: &[NoteEntry], from_dir: &str, indexes: &[usize]) -> Option<usize> {
    indexes.iter().copied().min_by(|&a, &b| {
        let da = folder_distance(from_dir, &entries[a].rel_path);
        let db = folder_distance(from_dir, &entries[b].rel_path);
        da.cmp(&db)
            .then_with(|| {
                entries[a]
                    .rel_path
                    .to_lowercase()
                    .cmp(&entries[b].rel_path.to_lowercase())
            })
            .then_with(|| entries[a].rel_path.cmp(&entries[b].rel_path))
    })
}

fn pick_candidates(candidates: Vec<NoteEntry>, from_dir: &str) -> Option<NoteEntry> {
    candidates.into_iter().min_by(|a, b| {
        let da = folder_distance(from_dir, &a.rel_path);
        let db = folder_distance(from_dir, &b.rel_path);
        da.cmp(&db)
            .then_with(|| a.rel_path.to_lowercase().cmp(&b.rel_path.to_lowercase()))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    })
}

/// A title that more notes than this share is read once per full build.
const SHARED_TITLE: usize = 64;

/// The notes of one shared title, by folder, so that the nearest to a note is
/// found without comparing every one of them.
struct SharedTitle {
    entries: Vec<NoteEntry>,
    /// Folder depth and lowercase path of each entry: the order among notes
    /// equally far away.
    order: Vec<(usize, String)>,
    top: TitleFolder,
}

#[derive(Default)]
struct TitleFolder {
    /// The first entry in `order` in this folder or below it.
    best: Option<usize>,
    children: HashMap<String, TitleFolder>,
}

impl SharedTitle {
    fn new(entries: Vec<NoteEntry>) -> Self {
        let mut order = Vec::with_capacity(entries.len());
        let mut top = TitleFolder::default();
        let mut parts = Vec::with_capacity(entries.len());
        for entry in &entries {
            let folders = folder_parts(&entry.rel_path);
            order.push((folders.len(), entry.rel_path.to_lowercase()));
            parts.push(folders);
        }
        let before = |a: usize, b: usize| {
            (&order[a], &entries[a].rel_path) < (&order[b], &entries[b].rel_path)
        };
        for (index, folders) in parts.into_iter().enumerate() {
            let mut node = &mut top;
            let mut rest = folders.into_iter();
            loop {
                if node.best.map_or(true, |best| before(index, best)) {
                    node.best = Some(index);
                }
                match rest.next() {
                    Some(folder) => node = node.children.entry(folder).or_default(),
                    None => break,
                }
            }
        }
        Self { entries, order, top }
    }

    /// The same note `pick_candidates` chooses. A folder's best entry is
    /// measured as if it shared no more than that folder with `from_dir`;
    /// one that shares more is measured again further down, and nearer.
    fn pick(&self, from_dir: &str) -> Option<NoteEntry> {
        let from: Vec<String> = from_dir
            .split('/')
            .filter(|p| !p.is_empty())
            .map(|p| p.to_lowercase())
            .collect();
        let mut node = Some(&self.top);
        let mut shared = 0;
        let mut found: Option<(usize, &str, &str, usize)> = None;
        while let Some(folder) = node {
            if let Some(index) = folder.best {
                let (depth, lower) = &self.order[index];
                let candidate = (
                    from.len() + depth - 2 * shared,
                    lower.as_str(),
                    self.entries[index].rel_path.as_str(),
                    index,
                );
                if found.map_or(true, |found| candidate < found) {
                    found = Some(candidate);
                }
            }
            node = from.get(shared).and_then(|part| folder.children.get(part));
            shared += 1;
        }
        found.map(|(_, _, _, index)| self.entries[index].clone())
    }
}

/// The notes of the titles one step of maintenance has asked for, so that many
/// links to one title read its notes once.
type TitleMemo = Mutex<HashMap<String, Arc<SharedTitle>>>;

/// The note titled `title` that is nearest to `from_dir`.
#[allow(clippy::too_many_arguments)]
fn resolve_title(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    root_key: &str,
    title: &str,
    router: Option<&PathRouter>,
    lookups: Lookups,
    from_dir: &str,
) -> Result<Option<NoteEntry>, String> {
    // Only a full build has `known`. While a folder is being moved, paths are
    // remapped as they are read, so nothing is kept.
    let still = router.map_or(true, |router| !router.has_rules());
    let known = lookups.known.filter(|_| still);
    let step = lookups.memo.filter(|_| still);
    // Folded like `COLLATE NOCASE`.
    let key = title.to_ascii_lowercase();
    let memo = step.or_else(|| known.map(|known| &known.shared));
    if let Some(memo) = memo {
        let kept = memo.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
        if let Some(shared) = kept {
            return Ok(shared.pick(from_dir));
        }
    }
    let hits = lookup_title(conn, vault_id, root, root_key, title, router, lookups)?;
    match memo {
        Some(memo) if step.is_some() || hits.len() > SHARED_TITLE => {
            let shared = Arc::new(SharedTitle::new(hits));
            let picked = shared.pick(from_dir);
            memo.lock().unwrap_or_else(|e| e.into_inner()).insert(key, shared);
            Ok(picked)
        }
        _ => Ok(pick_candidates(hits, from_dir)),
    }
}

#[derive(Debug, Clone, Default)]
pub struct NoteRefResolver {
    pub entries: Vec<NoteEntry>,
    pub by_rel_no_ext_lower: HashMap<String, usize>,
    pub by_rel_with_ext_lower: HashMap<String, usize>,
    pub by_title_lower: HashMap<String, Vec<usize>>,
    pub by_alias_lower: HashMap<String, Vec<usize>>,
    /// Lowercase last path segment (with and without `.md`) -> candidate indices.
    /// Suffix resolution consults only these buckets instead of every note.
    pub by_last_segment_lower: HashMap<String, Vec<usize>>,
    by_id: HashMap<String, usize>,
    by_abs_key: HashMap<String, usize>,
}

impl NoteRefResolver {
    pub fn from_entries(entries: Vec<NoteEntry>) -> Self {
        let mut resolver = Self {
            entries: Vec::with_capacity(entries.len()),
            ..Default::default()
        };
        for mut entry in entries {
            entry.rel_path = entry.rel_path.trim_matches('/').replace('\\', "/");
            let idx = resolver.entries.len();
            let rel_lower = entry.rel_path.to_lowercase();
            resolver
                .by_rel_with_ext_lower
                .entry(rel_lower.clone())
                .or_insert(idx);
            resolver
                .by_rel_no_ext_lower
                .entry(strip_md_ext(&rel_lower))
                .or_insert(idx);
            let title_lower = entry.title.trim().to_lowercase();
            if !title_lower.is_empty() {
                let list = resolver.by_title_lower.entry(title_lower).or_default();
                if list.last().copied() != Some(idx) {
                    list.push(idx);
                }
            }
            let stem_lower = Path::new(&entry.rel_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !stem_lower.is_empty() {
                let list = resolver.by_title_lower.entry(stem_lower.clone()).or_default();
                if list.last().copied() != Some(idx) {
                    list.push(idx);
                }
            }
            let last_segment = rel_lower.rsplit('/').next().unwrap_or(&rel_lower);
            for key in [
                last_segment.to_string(),
                strip_md_ext(last_segment),
                stem_lower,
            ] {
                if key.is_empty() {
                    continue;
                }
                let list = resolver.by_last_segment_lower.entry(key).or_default();
                if list.last().copied() != Some(idx) {
                    list.push(idx);
                }
            }
            for alias in &entry.aliases {
                let alias_lower = alias.trim().to_lowercase();
                if alias_lower.is_empty() {
                    continue;
                }
                let list = resolver.by_alias_lower.entry(alias_lower).or_default();
                if !list.contains(&idx) {
                    list.push(idx);
                }
            }
            resolver.by_id.insert(entry.id.clone(), idx);
            resolver.by_abs_key.insert(
                crate::path_util::compare_key(&entry.stored_abs_path),
                idx,
            );
            resolver.by_abs_key.insert(
                crate::path_util::compare_key(&entry.abs_path),
                idx,
            );
            resolver.entries.push(entry);
        }
        resolver
    }

    pub fn source_index_for_path(&self, source: &str) -> Option<usize> {
        self.by_abs_key
            .get(&crate::path_util::compare_key(source))
            .copied()
            .or_else(|| self.by_id.get(source).copied())
            .or_else(|| {
                let normalized = source.replace('\\', "/");
                let lower = normalized.trim_matches('/').to_lowercase();
                self.by_rel_with_ext_lower.get(&lower).copied()
            })
    }

    fn lookup_rel(&self, rel: &str) -> Option<usize> {
        let lower = rel.trim_matches('/').to_lowercase();
        if lower.is_empty() {
            return None;
        }
        if let Some(idx) = self.by_rel_with_ext_lower.get(&lower) {
            return Some(*idx);
        }
        if let Some(idx) = self.by_rel_no_ext_lower.get(&strip_md_ext(&lower)) {
            return Some(*idx);
        }
        let with_ext = if lower.ends_with(".md") {
            lower.clone()
        } else {
            format!("{lower}.md")
        };
        self.by_rel_with_ext_lower
            .get(&with_ext)
            .copied()
            .or_else(|| {
                let no_ext = strip_md_ext(&lower);
                let with_ext = format!("{no_ext}.md");
                self.by_rel_with_ext_lower.get(&with_ext).copied()
            })
    }

    /// Resolves a raw target from a source folder. Returns the matched index.
    pub fn resolve_index(
        &self,
        from_dir: &str,
        raw_target: &str,
        from_index: Option<usize>,
        remap: Option<&PathRouter>,
    ) -> Option<usize> {
        let mut cleaned = clean_ref_target(raw_target);
        if let Some(router) = remap {
            if !cleaned.is_empty() && cleaned.contains('/') {
                let remapped = router.remap_logical_rel(&cleaned);
                if remapped != cleaned {
                    cleaned = remapped;
                }
            }
        }
        if cleaned.is_empty() {
            return from_index;
        }
        // 1. exact vault-relative path.
        if let Some(idx) = self.lookup_rel(&cleaned) {
            return Some(idx);
        }
        // 2. relative to the source folder.
        let relative = join_relative_dir(from_dir, &cleaned);
        if !relative.is_empty() {
            if let Some(idx) = self.lookup_rel(&relative) {
                return Some(idx);
            }
        }
        // 3. suffix path match when target contains '/'. Narrow via the
        // last-segment map so this is O(matching files), not O(all notes).
        if cleaned.contains('/') {
            let lower = cleaned.trim_matches('/').to_lowercase();
            let lower_no_ext = strip_md_ext(&lower);
            let last_segment = lower.rsplit('/').next().unwrap_or(&lower);
            let last_no_ext = strip_md_ext(last_segment);
            let mut candidates: Vec<usize> = Vec::new();
            for key in [last_segment, last_no_ext.as_str()] {
                if let Some(indexes) = self.by_last_segment_lower.get(key) {
                    for &idx in indexes {
                        if candidates.contains(&idx) {
                            continue;
                        }
                        let rel = self.entries[idx].rel_path.to_lowercase();
                        let rel_no_ext = strip_md_ext(&rel);
                        let suffix_matches = rel.ends_with(&format!("/{lower}"))
                            || rel_no_ext.ends_with(&format!("/{lower_no_ext}"))
                            || rel == lower
                            || rel_no_ext == lower_no_ext;
                        if suffix_matches {
                            candidates.push(idx);
                        }
                    }
                }
            }
            if !candidates.is_empty() {
                return pick_candidate(&self.entries, from_dir, &candidates);
            }
        }
        // 4. title match with same-folder / nearest-folder tie breaking.
        let lower = cleaned.trim_matches('/').to_lowercase();
        let title_key = strip_md_ext(&lower);
        let last_segment = lower.rsplit('/').next().unwrap_or(&lower);
        let last_no_ext = strip_md_ext(last_segment);
        for key in [
            lower.as_str(),
            title_key.as_str(),
            last_segment,
            last_no_ext.as_str(),
        ] {
            if let Some(indexes) = self.by_title_lower.get(key) {
                if let Some(idx) = pick_candidate(&self.entries, from_dir, indexes) {
                    return Some(idx);
                }
            }
        }
        // 5. YAML alias match.
        for key in [
            lower.as_str(),
            title_key.as_str(),
            last_segment,
            last_no_ext.as_str(),
        ] {
            if let Some(indexes) = self.by_alias_lower.get(key) {
                if let Some(idx) = pick_candidate(&self.entries, from_dir, indexes) {
                    return Some(idx);
                }
            }
        }
        None
    }

    #[allow(dead_code)]
    pub fn resolve(
        &self,
        from_dir: &str,
        raw_target: &str,
        from_index: Option<usize>,
    ) -> Option<&NoteEntry> {
        self.resolve_index(from_dir, raw_target, from_index, None)
            .and_then(|idx| self.entries.get(idx))
    }

    /// Loads indexed notes + aliases from SQLite. Prefers `knowledge_notes`
    /// (vault-scoped index), falling back to the legacy `notes` table.
    pub fn from_conn(
        conn: &Connection,
        vault_id: Option<&str>,
        vault_root: Option<&Path>,
        router: Option<&PathRouter>,
    ) -> Result<Self, String> {
        let mut aliases_by_key: HashMap<String, Vec<String>> = HashMap::new();
        let has_aliases: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='aliases')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if has_aliases {
            let mut stmt = conn
                .prepare("SELECT note_id, alias FROM aliases WHERE alias IS NOT NULL AND trim(alias) != ''")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (note_id, alias) = row.map_err(|e| e.to_string())?;
                aliases_by_key.entry(note_id).or_default().push(alias);
            }
        }

        let has_knowledge: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_notes')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);

        let mut raw_entries: Vec<(String, String, String, String)> = Vec::new(); // id, path, title, root
        if has_knowledge {
            let sql = if vault_id.is_some() {
                "SELECT n.id, n.path, n.title, v.root
                 FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id
                 WHERE n.deleted=0 AND n.vault_id=?1"
            } else {
                "SELECT n.id, n.path, n.title, v.root
                 FROM knowledge_notes n JOIN knowledge_vaults v ON v.id=n.vault_id
                 WHERE n.deleted=0"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = if let Some(vault_id) = vault_id {
                stmt.query_map(params![vault_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
            } else {
                stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
            };
            raw_entries = rows;
        }

        let roots: Vec<String> = if raw_entries.is_empty() {
            let mut roots = Vec::new();
            if let Some(root) = vault_root {
                roots.push(vault_root_key(root));
            } else {
                if let Ok(mut stmt) = conn.prepare("SELECT root FROM knowledge_vaults") {
                    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                        for root in rows.flatten() {
                            roots.push(crate::path_util::path_id(Path::new(&root)));
                        }
                    }
                }
            }
            if roots.is_empty() {
                roots.push(String::new());
            }
            let mut stmt = conn
                .prepare("SELECT id, path, title FROM notes WHERE path != '' AND title != ''")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, path, title) = row.map_err(|e| e.to_string())?;
                raw_entries.push((id, path, title, roots[0].clone()));
            }
            roots
        } else {
            Vec::new()
        };
        let _ = roots;

        let mut entries = Vec::with_capacity(raw_entries.len());
        for (id, path, title, root) in raw_entries {
            let root_key = if root.is_empty() {
                vault_root.map(vault_root_key).unwrap_or_default()
            } else {
                root
            };
            let raw_rel = if let Some(root) = vault_root {
                relative_slashes(root, Path::new(&path))
                    .or_else(|| relative_slashes_from_key(&vault_root_key(root), &path))
            } else {
                relative_slashes_from_key(&root_key, &path)
            }
            .unwrap_or_else(|| {
                // Legacy entries with no matching root: use the normalized path
                // without a leading separator.
                path.replace('\\', "/")
                    .trim_start_matches('/')
                    .to_string()
            });
            let rel_path = router
                .map(|r| r.remap_logical_rel(&raw_rel))
                .unwrap_or_else(|| raw_rel.clone());
            let abs_path = if rel_path == raw_rel {
                crate::path_util::path_id(Path::new(&path))
            } else if let Some(root) = vault_root {
                crate::path_util::path_id(&root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR)))
            } else {
                crate::path_util::path_id(Path::new(&path))
            };
            let mut aliases = aliases_by_key.get(&path).cloned().unwrap_or_default();
            if let Some(extra) = aliases_by_key.get(&id) {
                for alias in extra {
                    if !aliases.contains(alias) {
                        aliases.push(alias.clone());
                    }
                }
            }
            entries.push(NoteEntry {
                id,
                stored_abs_path: path,
                rel_path,
                abs_path,
                title,
                aliases,
            });
        }
        Ok(Self::from_entries(entries))
    }
}

fn citation_target(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    let body = lower
        .strip_prefix("note")
        .or_else(|| lower.strip_prefix("nb"))
        .unwrap_or(&lower)
        .trim();
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

/// Builds the canonical accurate graph payload for a vault.
pub fn build_graph(
    conn: &Connection,
    vault_id: Option<&str>,
    vault_root: Option<&Path>,
    router: Option<&PathRouter>,
) -> Result<GraphPayload, String> {
    if let (Some(vault_id), Some(root)) = (vault_id, vault_root) {
        let router_idle = router
            .map(|router| router.active_relocations().is_empty())
            .unwrap_or(true);
        if let Some(behind) = router_idle
            .then(|| graph_edge_rows(conn, vault_id))
            .flatten()
        {
            if let Some(graph) = build_graph_from_resolved_edges(conn, vault_id, root, behind)? {
                return Ok(graph);
            }
        }
    }
    let resolver = NoteRefResolver::from_conn(conn, vault_id, vault_root, router)?;

    // Raw outgoing link targets: legacy `links` (source path) plus
    // `knowledge_edges` (source knowledge id). Unioned for compatibility.
    let mut raw_links: Vec<(usize, String)> = Vec::new();
    let has_links: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='links')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_links {
        let mut stmt = conn
            .prepare("SELECT source, target FROM links WHERE source != '' AND target != ''")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (source, target) = row.map_err(|e| e.to_string())?;
            if let Some(idx) = resolver.source_index_for_path(&source) {
                raw_links.push((idx, target));
            }
        }
    }
    let has_edges: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_edges')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_edges {
        let sql = if vault_id.is_some() {
            "SELECT n.id, n.path, e.target_ref
             FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source
             WHERE n.deleted=0 AND n.vault_id=?1"
        } else {
            "SELECT n.id, n.path, e.target_ref
             FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source
             WHERE n.deleted=0"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let mut handle_row = |id: String, path: String, target: String| {
            if let Some(idx) = resolver.source_index_for_path(&path) {
                raw_links.push((idx, target));
            } else if let Some(idx) = resolver.source_index_for_path(&id) {
                raw_links.push((idx, target));
            }
        };
        if let Some(vault_id) = vault_id {
            let rows = stmt
                .query_map(params![vault_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, path, target) = row.map_err(|e| e.to_string())?;
                handle_row(id, path, target);
            }
        } else {
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, path, target) = row.map_err(|e| e.to_string())?;
                handle_row(id, path, target);
            }
        }
    }

    let existing_ids_lower: HashSet<String> = resolver
        .entries
        .iter()
        .map(|e| e.rel_path.to_lowercase())
        .collect();
    let mut ghosts: HashMap<String, String> = HashMap::new(); // lower -> display id
    let mut edges: Vec<(String, String)> = Vec::new();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();
    let mut seen_raw: HashSet<(usize, String)> = HashSet::new();

    for (source_idx, raw_target) in raw_links {
        let clean_key = clean_ref_target(&raw_target).to_lowercase();
        if !seen_raw.insert((source_idx, clean_key)) {
            continue;
        }
        let source_entry = &resolver.entries[source_idx];
        let from_dir = parent_rel_of(&source_entry.rel_path);
        let resolved = resolver.resolve_index(
            &from_dir,
            &raw_target,
            Some(source_idx),
            router,
        );
        if citation_target(&raw_target) && resolved.is_none() {
            continue;
        }
        let target_id = if let Some(target_idx) = resolved {
            if target_idx == source_idx {
                continue;
            }
            resolver.entries[target_idx].rel_path.clone()
        } else {
            let mut cleaned = clean_ref_target(&raw_target);
            if let Some(router) = router {
                if !cleaned.is_empty() && cleaned.contains('/') {
                    cleaned = router.remap_logical_rel(&cleaned);
                }
            }
            if cleaned.is_empty() {
                continue;
            }
            if let Some(existing_idx) = resolver.lookup_rel(&cleaned) {
                if existing_idx == source_idx {
                    continue;
                }
                resolver.entries[existing_idx].rel_path.clone()
            } else if existing_ids_lower.contains(&cleaned.to_lowercase()) {
                resolver.entries
                    .iter()
                    .find(|e| e.rel_path.eq_ignore_ascii_case(&cleaned))
                    .map(|e| e.rel_path.clone())
                    .unwrap_or_else(|| cleaned.clone())
            } else {
                let lower = cleaned.to_lowercase();
                let display = ghosts.entry(lower).or_insert_with(|| cleaned.clone()).clone();
                display
            }
        };
        let source_id = source_entry.rel_path.clone();
        if source_id == target_id {
            continue;
        }
        // Deduplicate as an undirected pair while preserving the canonical
        // source -> target node-id strings on the emitted link.
        let key = if source_id <= target_id {
            (source_id.clone(), target_id.clone())
        } else {
            (target_id.clone(), source_id.clone())
        };
        if seen_edges.insert(key) {
            edges.push((source_id, target_id));
        }
    }

    let mut degree: HashMap<String, usize> = HashMap::new();
    for (a, b) in &edges {
        *degree.entry(a.clone()).or_insert(0) += 1;
        *degree.entry(b.clone()).or_insert(0) += 1;
    }

    let mut existing_entries: Vec<&NoteEntry> = resolver.entries.iter().collect();
    existing_entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let mut nodes: Vec<GraphNodeMeta> = existing_entries
        .iter()
        .map(|entry| GraphNodeMeta {
            id: entry.rel_path.clone(),
            title: entry.title.clone(),
            exists: true,
            links_count: Some(degree.get(&entry.rel_path).copied().unwrap_or(0)),
        })
        .collect();
    let mut ghost_ids: Vec<String> = ghosts.into_values().collect();
    ghost_ids.sort();
    for id in ghost_ids {
        nodes.push(GraphNodeMeta {
            title: id.clone(),
            links_count: Some(degree.get(&id).copied().unwrap_or(0)),
            id,
            exists: false,
        });
    }
    let mut links: Vec<GraphLinkMeta> = edges
        .into_iter()
        .map(|(source, target)| GraphLinkMeta { source, target })
        .collect();
    links.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.target.cmp(&b.target))
    });
    Ok(GraphPayload {
        version: crate::db::current_graph_version(Some(conn)),
        nodes,
        links,
    })
}

/// An edge target that is the stored path of a note which is not there any more.
/// Unresolved links are kept as they were written, so only a cache that is
/// behind holds such a path: the note was deleted or has moved.
pub(crate) fn gone_note(target: &str, vault_prefix: &str) -> bool {
    target.starts_with(vault_prefix)
        && Path::new(target)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// Fast graph projection from the resolved edge cache. Returns `None` on
/// minimal legacy databases without `knowledge_notes` rows.
fn build_graph_from_resolved_edges(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    behind: bool,
) -> Result<Option<GraphPayload>, String> {
    if !crate::knowledge::table_exists(conn, "knowledge_notes") {
        return Ok(None);
    }
    // Read first: a catch-up finishing meanwhile must leave this one old.
    let version = crate::db::current_graph_version(Some(conn));
    let range = vault_path_range(root);
    let root_key = vault_root_key(root);
    let mut existing: Vec<(String, String)> = Vec::new(); // (rel_path, title)
    {
        let mut stmt = conn
            .prepare(
                "SELECT path, title FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([vault_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, title) = row.map_err(|e| e.to_string())?;
            let Some(rel) = relative_slashes(root, Path::new(&path))
                .or_else(|| relative_slashes_from_key(&root_key, &path))
            else {
                continue;
            };
            existing.push((rel, title));
        }
    }
    if existing.is_empty() {
        return Ok(None);
    }
    existing.sort_by(|a, b| a.0.cmp(&b.0));
    let existing_lower: HashMap<String, String> = existing
        .iter()
        .map(|(rel, _)| (rel.to_lowercase(), rel.clone()))
        .collect();
    let mut edges: Vec<(String, String)> = Vec::new();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();
    let mut seen_ghosts: HashMap<String, String> = HashMap::new();
    for (source_abs, target_raw) in resolved_edges_for_vault(conn, root)? {
        let Some(source_rel) = relative_slashes(root, Path::new(&source_abs))
            .or_else(|| relative_slashes_from_key(&root_key, &source_abs))
        else {
            continue;
        };
        let Some(source_id) = existing_lower.get(&source_rel.to_lowercase()).cloned() else {
            continue;
        };
        let target_id = if let Some(target_rel) = relative_slashes(root, Path::new(&target_raw))
            .or_else(|| relative_slashes_from_key(&root_key, &target_raw))
        {
            match existing_lower.get(&target_rel.to_lowercase()) {
                Some(rel) => rel.clone(),
                None if behind && gone_note(&target_raw, &range.0) => continue,
                None => match seen_ghosts.get(&target_rel.to_lowercase()) {
                    Some(ghost) => ghost.clone(),
                    None => {
                        seen_ghosts.insert(target_rel.to_lowercase(), target_rel.clone());
                        target_rel
                    }
                },
            }
        } else {
            match seen_ghosts.get(&target_raw.to_lowercase()) {
                Some(ghost) => ghost.clone(),
                None => {
                    seen_ghosts.insert(target_raw.to_lowercase(), target_raw.clone());
                    target_raw
                }
            }
        };
        if source_id == target_id {
            continue;
        }
        let key = if source_id <= target_id {
            (source_id.clone(), target_id.clone())
        } else {
            (target_id.clone(), source_id.clone())
        };
        if seen_edges.insert(key) {
            edges.push((source_id, target_id));
        }
    }
    let mut degree: HashMap<String, usize> = HashMap::new();
    for (a, b) in &edges {
        *degree.entry(a.clone()).or_insert(0) += 1;
        *degree.entry(b.clone()).or_insert(0) += 1;
    }
    let mut nodes: Vec<GraphNodeMeta> = existing
        .iter()
        .map(|(rel, title)| GraphNodeMeta {
            id: rel.clone(),
            title: title.clone(),
            exists: true,
            links_count: Some(degree.get(rel).copied().unwrap_or(0)),
        })
        .collect();
    let mut ghost_ids: Vec<String> = seen_ghosts.into_values().collect();
    ghost_ids.sort();
    for id in ghost_ids {
        nodes.push(GraphNodeMeta {
            title: id.clone(),
            links_count: Some(degree.get(&id).copied().unwrap_or(0)),
            id,
            exists: false,
        });
    }
    let mut links: Vec<GraphLinkMeta> = edges
        .into_iter()
        .map(|(source, target)| GraphLinkMeta { source, target })
        .collect();
    links.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then_with(|| a.target.cmp(&b.target))
    });
    Ok(Some(GraphPayload {
        version,
        nodes,
        links,
    }))
}

fn row_to_candidate(
    root: &Path,
    root_key: &str,
    router: Option<&PathRouter>,
    stored_path: &str,
    title: String,
) -> Option<NoteEntry> {
    let raw_rel = relative_slashes(root, Path::new(stored_path))
        .or_else(|| relative_slashes_from_key(root_key, stored_path))?;
    let rel_path = router
        .map(|r| r.remap_logical_rel(&raw_rel))
        .unwrap_or_else(|| raw_rel.clone());
    let abs_path = if rel_path == raw_rel {
        crate::path_util::path_id(Path::new(stored_path))
    } else {
        crate::path_util::path_id(&root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR)))
    };
    Some(NoteEntry {
        id: stored_path.to_string(),
        stored_abs_path: stored_path.to_string(),
        rel_path,
        abs_path,
        title,
        aliases: Vec::new(),
    })
}

/// Exact-path SQL variants. Kept as constants so query-plan tests exercise the
/// exact statements production uses (BINARY index first, NOCASE index fallback).
const KNOWLEDGE_EXACT_SQL: &str =
    "SELECT path, title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND path = ?2 LIMIT 1";
const KNOWLEDGE_EXACT_NOCASE_SQL: &str =
    "SELECT path, title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND path = ?2 COLLATE NOCASE LIMIT 1";
const NOTES_EXACT_SQL: &str = "SELECT id, title FROM notes WHERE id = ?1 LIMIT 1";
const NOTES_EXACT_NOCASE_SQL: &str =
    "SELECT id, title FROM notes WHERE id = ?1 COLLATE NOCASE LIMIT 1";
const NOTES_TITLE_SQL: &str =
    "SELECT id, title FROM notes WHERE title = ?1 COLLATE NOCASE";
const KNOWLEDGE_TITLE_SQL: &str =
    "SELECT path, title FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0 AND title = ?2 COLLATE NOCASE";
const ALIAS_LOOKUP_SQL: &str =
    "SELECT a.note_id, COALESCE(n.title, ''), COALESCE(n.path, a.note_id)
     FROM aliases a LEFT JOIN notes n ON n.id=a.note_id
     WHERE a.alias = ?1 COLLATE NOCASE";

/// Hashes of every key a lookup can match, so a full build skips the queries
/// that cannot return a row. Keys are folded like `COLLATE NOCASE`; a clash
/// only costs a query. About 10 bytes per key.
#[derive(Default)]
pub(crate) struct KnownKeys {
    paths: HashSet<u64>,
    ids: HashSet<u64>,
    titles: HashSet<u64>,
    aliases: HashSet<u64>,
    /// Notes of the titles that many share, filled as links ask for them. A
    /// note that changes later is replayed with the notes that link to it.
    shared: Mutex<HashMap<String, Arc<SharedTitle>>>,
}

fn key_hash(key: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for byte in key.bytes() {
        byte.to_ascii_lowercase().hash(&mut hasher);
    }
    hasher.finish()
}

fn may_match(set: Option<&HashSet<u64>>, key: &str) -> bool {
    set.map_or(true, |set| set.contains(&key_hash(key)))
}

impl KnownKeys {
    fn load(conn: &Connection, vault_id: &str) -> Result<Self, String> {
        let mut known = Self::default();
        let error = |e: rusqlite::Error| e.to_string();
        let mut add = |sql: &str,
                       params: &[&dyn rusqlite::ToSql],
                       first: &mut HashSet<u64>,
                       second: Option<&mut HashSet<u64>>|
         -> Result<(), String> {
            let mut second = second;
            let mut stmt = conn.prepare(sql).map_err(error)?;
            let mut rows = stmt.query(params).map_err(error)?;
            while let Some(row) = rows.next().map_err(error)? {
                if let Some(value) = row.get::<_, Option<String>>(0).map_err(error)? {
                    first.insert(key_hash(&value));
                }
                if let Some(set) = second.as_deref_mut() {
                    if let Some(value) = row.get::<_, Option<String>>(1).map_err(error)? {
                        set.insert(key_hash(&value));
                    }
                }
            }
            Ok(())
        };
        add(
            "SELECT path, title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
            &[&vault_id],
            &mut known.paths,
            Some(&mut known.titles),
        )?;
        if crate::knowledge::table_exists(conn, "notes") {
            add(
                "SELECT id, title FROM notes",
                &[],
                &mut known.ids,
                Some(&mut known.titles),
            )?;
        }
        if crate::knowledge::table_exists(conn, "aliases") {
            add("SELECT alias FROM aliases", &[], &mut known.aliases, None)?;
        }
        Ok(known)
    }
}

/// What one full build keeps between its steps.
pub(crate) struct EdgeBuild {
    known: KnownKeys,
    /// Read connections that resolve beside each other; none for a database
    /// in memory.
    readers: Vec<Connection>,
}

/// Most threads that resolve links at once during a full build.
const EDGE_READERS: usize = 4;

impl EdgeBuild {
    fn new(conn: &Connection, vault_id: &str) -> Result<Self, String> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
        let mut readers = Vec::new();
        if let Some(path) = conn.path().filter(|path| !path.is_empty()) {
            for _ in 0..threads.min(EDGE_READERS) {
                let reader = Connection::open_with_flags(
                    path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| e.to_string())?;
                reader
                    .busy_timeout(Duration::from_secs(5))
                    .and_then(|()| {
                        reader.execute_batch(
                            "PRAGMA cache_size=-16384; PRAGMA mmap_size=134217728;",
                        )
                    })
                    .map_err(|e| e.to_string())?;
                reader.set_prepared_statement_cache_capacity(64);
                readers.push(reader);
            }
        }
        Ok(Self { known: KnownKeys::load(conn, vault_id)?, readers })
    }
}

#[derive(Clone, Copy)]
struct Lookups<'a> {
    knowledge: bool,
    notes: bool,
    known: Option<&'a KnownKeys>,
    memo: Option<&'a TitleMemo>,
}

fn lookup_exact(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    root_key: &str,
    rel: &str,
    router: Option<&PathRouter>,
    lookups: Lookups,
) -> Result<Option<NoteEntry>, String> {
    let mut variants: Vec<String> = vec![rel.to_string()];
    let lower = rel.to_lowercase();
    if lower.ends_with(".md") {
        variants.push(rel[..rel.len() - 3].to_string());
    } else {
        variants.push(format!("{rel}.md"));
        variants.push(format!("{rel}.markdown"));
    }
    for variant in variants {
        let abs = crate::path_util::path_id(
            &root.join(variant.replace('/', std::path::MAIN_SEPARATOR_STR)),
        );
        if lookups.knowledge && may_match(lookups.known.map(|k| &k.paths), &abs) {
            let exact: Option<(String, String)> = conn
                .prepare_cached(KNOWLEDGE_EXACT_SQL)
                .map_err(|e| e.to_string())?
                .query_row(params![vault_id, &abs], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(|e| e.to_string())?;
            let row = if exact.is_some() {
                exact
            } else {
                conn.prepare_cached(KNOWLEDGE_EXACT_NOCASE_SQL)
                    .map_err(|e| e.to_string())?
                    .query_row(params![vault_id, &abs], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(|e| e.to_string())?
            };
            if let Some((path, title)) = row {
                if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                    return Ok(Some(entry));
                }
            }
        }
        if !lookups.notes || !may_match(lookups.known.map(|k| &k.ids), &abs) {
            continue;
        }
        let exact: Option<(String, String)> = conn
            .prepare_cached(NOTES_EXACT_SQL)
            .map_err(|e| e.to_string())?
            .query_row(params![&abs], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(|e| e.to_string())?;
        let row = if exact.is_some() {
            exact
        } else {
            conn.prepare_cached(NOTES_EXACT_NOCASE_SQL)
                .map_err(|e| e.to_string())?
                .query_row(params![&abs], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(|e| e.to_string())?
        };
        if let Some((path, title)) = row {
            if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                return Ok(Some(entry));
            }
        }
    }
    Ok(None)
}

fn lookup_title(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    root_key: &str,
    title: &str,
    router: Option<&PathRouter>,
    lookups: Lookups,
) -> Result<Vec<NoteEntry>, String> {
    let mut out = Vec::new();
    if !may_match(lookups.known.map(|k| &k.titles), title) {
        return Ok(out);
    }
    let mut seen = HashSet::new();
    if lookups.notes {
        let mut stmt = conn
            .prepare_cached(NOTES_TITLE_SQL)
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![title], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, title) = row.map_err(|e| e.to_string())?;
            if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                if seen.insert(entry.rel_path.to_lowercase()) {
                    out.push(entry);
                }
            }
        }
    }
    if out.is_empty() && lookups.knowledge {
        let mut stmt = conn
            .prepare_cached(KNOWLEDGE_TITLE_SQL)
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, title], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, title) = row.map_err(|e| e.to_string())?;
            if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                if seen.insert(entry.rel_path.to_lowercase()) {
                    out.push(entry);
                }
            }
        }
    }
    Ok(out)
}

fn lookup_alias(
    conn: &Connection,
    root: &Path,
    root_key: &str,
    alias: &str,
    router: Option<&PathRouter>,
) -> Result<Vec<NoteEntry>, String> {
    if !crate::knowledge::table_exists(conn, "aliases") {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let sql = if crate::knowledge::table_exists(conn, "notes") {
        ALIAS_LOOKUP_SQL
    } else {
        "SELECT note_id, '', note_id FROM aliases WHERE alias = ?1 COLLATE NOCASE"
    };
    let mut stmt = conn
        .prepare_cached(sql)
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![alias], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (note_id, title, path) = row.map_err(|e| e.to_string())?;
        let title = if title.is_empty() {
            Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            title
        };
        let _ = note_id;
        if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
            if seen.insert(entry.rel_path.to_lowercase()) {
                out.push(entry);
            }
        }
    }
    Ok(out)
}

fn lookup_suffix(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    root_key: &str,
    target: &str,
    router: Option<&PathRouter>,
    lookups: Lookups,
) -> Result<Vec<NoteEntry>, String> {
    let trimmed = target.trim_matches('/');
    let lower = trimmed.to_lowercase();
    let no_ext = strip_md_ext(&lower);
    let stem = strip_md_ext(trimmed.rsplit('/').next().unwrap_or(""));
    if !stem.is_empty() {
        // Narrow candidates via the NOCASE title B-tree instead of scanning
        // every path with `LIKE '%/...'`, then apply the exact suffix filter.
        let candidates = lookup_title(
            conn,
            vault_id,
            root,
            root_key,
            &stem,
            router,
            lookups,
        )?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for entry in candidates {
            let rel_lower = entry.rel_path.to_lowercase();
            let rel_no_ext = strip_md_ext(&rel_lower);
            if rel_lower.ends_with(&format!("/{lower}"))
                || rel_lower == lower
                || rel_no_ext.ends_with(&format!("/{no_ext}"))
                || rel_no_ext == no_ext
            {
                if seen.insert(entry.rel_path.to_lowercase()) {
                    out.push(entry);
                }
            }
        }
        return Ok(out);
    }
    let mut patterns: Vec<String> = vec![
        format!("%/{}", lower.replace('\'', "''")),
        format!("%/{}", no_ext.replace('\'', "''")),
    ];
    if !lower.ends_with(".md") {
        patterns.push(format!("%/{}.md", no_ext.replace('\'', "''")));
        patterns.push(format!("%/{}.markdown", no_ext.replace('\'', "''")));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for pattern in patterns {
        if lookups.knowledge {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT path, title FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0
                       AND replace(lower(path), '\\', '/') LIKE ?2 ESCAPE '\\'",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![vault_id, pattern], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (path, title) = row.map_err(|e| e.to_string())?;
                if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                    let rel_lower = entry.rel_path.to_lowercase();
                    let rel_no_ext = strip_md_ext(&rel_lower);
                    if (rel_lower.ends_with(&format!("/{lower}")) || rel_lower == lower)
                        || (rel_no_ext.ends_with(&format!("/{no_ext}")) || rel_no_ext == no_ext)
                    {
                        if seen.insert(entry.rel_path.to_lowercase()) {
                            out.push(entry);
                        }
                    }
                }
            }
        }
        if !lookups.notes {
            continue;
        }
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, title FROM notes
                 WHERE replace(lower(id), '\\', '/') LIKE ?1 ESCAPE '\\'",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![pattern], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, title) = row.map_err(|e| e.to_string())?;
            if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                let rel_lower = entry.rel_path.to_lowercase();
                let rel_no_ext = strip_md_ext(&rel_lower);
                if (rel_lower.ends_with(&format!("/{lower}")) || rel_lower == lower)
                    || (rel_no_ext.ends_with(&format!("/{no_ext}")) || rel_no_ext == no_ext)
                {
                    if seen.insert(entry.rel_path.to_lowercase()) {
                        out.push(entry);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Resolves a batch of raw target strings for a vault using indexed SQL
/// queries (no full resolver load). Used by `resolve_note_refs`.
pub fn resolve_note_refs_with_conn(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    from_path: Option<&str>,
    targets: &[String],
    router: Option<&PathRouter>,
) -> Result<Vec<ResolvedNoteRef>, String> {
    resolve_refs(conn, vault_id, root, from_path, targets, router, None, None)
}

#[cfg(test)]
thread_local! {
    /// Links resolved while this thread's connection held the write lock.
    static LOCKED_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_lookup_under_write_lock(conn: &Connection) {
    // SAFETY: a live connection, and a null name asks about every database.
    let state = unsafe { rusqlite::ffi::sqlite3_txn_state(conn.handle(), std::ptr::null()) };
    if state == rusqlite::ffi::SQLITE_TXN_WRITE {
        LOCKED_LOOKUPS.with(|count| count.set(count.get() + 1));
    }
}

fn resolve_refs(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    from_path: Option<&str>,
    targets: &[String],
    router: Option<&PathRouter>,
    known: Option<&KnownKeys>,
    memo: Option<&TitleMemo>,
) -> Result<Vec<ResolvedNoteRef>, String> {
    #[cfg(test)]
    note_lookup_under_write_lock(conn);
    let root_key = vault_root_key(root);
    let lookups = Lookups {
        knowledge: crate::knowledge::table_exists(conn, "knowledge_notes"),
        notes: crate::knowledge::table_exists(conn, "notes"),
        known,
        memo,
    };

    let from_rel = from_path.and_then(|path| {
        let p = Path::new(path);
        let looks_absolute = p.is_absolute()
            || path.starts_with('/')
            || path.starts_with('\\')
            || crate::path_util::is_windows_absolute(path);
        if looks_absolute {
            relative_slashes(root, p)
                .or_else(|| relative_slashes_from_key(&root_key, path))
                .or_else(|| {
                    crate::path_util::strip_verbatim_str(&crate::path_util::path_id(p))
                        .strip_prefix(&crate::path_util::path_id(root))
                        .map(|rest| rest.trim_start_matches(['/', '\\']).replace('\\', "/"))
                })
        } else {
            Some(path.replace('\\', "/").trim_matches('/').to_string())
        }
    });
    let from_rel_logical = from_rel.as_deref().map(|rel| {
        router
            .map(|r| r.remap_logical_rel(rel))
            .unwrap_or_else(|| rel.to_string())
    });
    let from_dir = from_rel_logical
        .as_deref()
        .map(parent_rel_of)
        .unwrap_or_default();
    let from_entry = if let Some(rel) = from_rel_logical.as_deref() {
        lookup_exact(
            conn,
            vault_id,
            root,
            &root_key,
            rel,
            router,
            lookups,
        )
        .ok()
        .flatten()
    } else {
        None
    };

    let mut out = Vec::with_capacity(targets.len());
    let mut cache: HashMap<String, Option<NoteEntry>> = HashMap::new();
    for raw in targets {
        let cached_key = format!("{}|{}", from_dir, raw);
        let resolved = if let Some(hit) = cache.get(&cached_key) {
            hit.clone()
        } else {
            let mut cleaned = clean_ref_target(raw);
            if let Some(router) = router {
                if !cleaned.is_empty() {
                    let remapped = router.remap_logical_rel(&cleaned);
                    if remapped != cleaned {
                        cleaned = remapped;
                    }
                }
            }
            let found = if cleaned.is_empty() {
                from_entry.clone()
            } else {
                // 1. exact relative path.
                let exact = lookup_exact(
                    conn,
                    vault_id,
                    root,
                    &root_key,
                    &cleaned,
                    router,
                    lookups,
                )?;
                if exact.is_some() {
                    exact
                } else {
                    // 2. relative to the source folder.
                    let joined = join_relative_dir(&from_dir, &cleaned);
                    let relative = if joined.is_empty() {
                        None
                    } else {
                        lookup_exact(
                            conn,
                            vault_id,
                            root,
                            &root_key,
                            &joined,
                            router,
                            lookups,
                        )?
                    };
                    if relative.is_some() {
                        relative
                    } else if cleaned.contains('/') {
                        // 3. suffix path.
                        let suffix = lookup_suffix(
                            conn,
                            vault_id,
                            root,
                            &root_key,
                            &cleaned,
                            router,
                            lookups,
                        )?;
                        pick_candidates(suffix, &from_dir)
                    } else {
                        None
                    }
                }
            };
            let found = if found.is_some() {
                found
            } else {
                let no_ext = strip_md_ext(&cleaned);
                let last_segment = cleaned.rsplit('/').next().unwrap_or(&cleaned);
                let last_no_ext = strip_md_ext(last_segment);
                let keys: Vec<&str> = vec![
                    cleaned.as_str(),
                    no_ext.as_str(),
                    last_segment,
                    last_no_ext.as_str(),
                ];
                // 4. title match with same-folder / nearest-folder tie breaking.
                let mut title_entry = None;
                for key in &keys {
                    let title_hit = resolve_title(
                        conn,
                        vault_id,
                        root,
                        &root_key,
                        key,
                        router,
                        lookups,
                        &from_dir,
                    )?;
                    if let Some(entry) = title_hit {
                        title_entry = Some(entry);
                        break;
                    }
                }
                if title_entry.is_some() {
                    title_entry
                } else {
                    // 5. YAML alias match.
                    let mut alias_entry = None;
                    for key in &keys {
                        let alias_hit =
                            match may_match(known.map(|k| &k.aliases), key) {
                                true => lookup_alias(conn, root, &root_key, key, router)?,
                                false => Vec::new(),
                            };
                        if let Some(entry) = pick_candidates(alias_hit, &from_dir) {
                            alias_entry = Some(entry);
                            break;
                        }
                    }
                    alias_entry
                }
            };
            cache.insert(cached_key, found.clone());
            found
        };
        if let Some(entry) = resolved {
            out.push(ResolvedNoteRef {
                query: raw.clone(),
                exists: true,
                path: entry.abs_path,
                relative_path: entry.rel_path,
                title: entry.title,
            });
        } else {
            let cleaned = clean_ref_target(raw);
            let normalized = if cleaned.is_empty() {
                raw.trim().replace('\\', "/")
            } else {
                cleaned
            };
            let label = normalized
                .rsplit('/')
                .next()
                .unwrap_or(&normalized)
                .to_string();
            let label = strip_md_ext(&label);
            out.push(ResolvedNoteRef {
                query: raw.clone(),
                exists: false,
                path: normalized.clone(),
                relative_path: normalized,
                title: label,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Resolved graph edge cache, degrees and maintenance
//
// The cache is filled by a resumable rebuild and then kept current by
// replaying notes whose `updated_at` moved past a watermark. Every writer
// (indexer, watcher, relocation, older builds) goes through `knowledge_notes`,
// so no write path needs a hook.
// ---------------------------------------------------------------------------

pub const RESOLVED_EDGES_TASK: &str = "resolved_graph_edges";

/// Changed notes a reader replays inline before falling back.
pub(crate) const INLINE_CHANGES: usize = 200;
/// Referrers a reader re-resolves inline before falling back.
const INLINE_SOURCES: usize = 200;

/// The rest of the cursor's second, then the later ones: after a folder rename
/// thousands of notes share an `updated_at`, and one `>=` range would walk the
/// earlier of them for every page.
pub(crate) const CHANGED_NOTES_SQL: &str = "SELECT id, path, title, deleted, updated_at FROM knowledge_notes
     WHERE vault_id=?1 AND updated_at=?2 AND id>?3
     UNION ALL
     SELECT id, path, title, deleted, updated_at FROM knowledge_notes
     WHERE vault_id=?1 AND updated_at>?2
     ORDER BY updated_at, id LIMIT ?4";
const REFERRERS_BY_KEY_SQL: &str = "SELECT n.path FROM knowledge_edge_targets t
     CROSS JOIN knowledge_notes n ON n.id=t.source AND n.vault_id=?1 AND n.deleted=0
     WHERE t.target_key=?2";
const SOURCES_OF_TARGET_SQL: &str = "SELECT source FROM resolved_graph_edges
     WHERE target=?1 AND source>=?2 AND source<?3";
const TARGETS_OF_SOURCE_SQL: &str =
    "SELECT target FROM resolved_graph_edges WHERE source=?1 ORDER BY target";

fn root_for_vault(conn: &Connection, vault_id: &str) -> Result<PathBuf, String> {
    let root: Option<String> = conn
        .query_row(
            "SELECT root FROM knowledge_vaults WHERE id=?1",
            [vault_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match root {
        Some(root) if !root.trim().is_empty() => Ok(PathBuf::from(root)),
        _ => Err("Vault not found".into()),
    }
}

/// `[lower, upper)` bounds of every note path inside the vault.
pub(crate) fn vault_path_range(root: &Path) -> (String, String) {
    let prefix = crate::vault_tree::vault_path_prefix(&vault_root_key(root));
    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
    (prefix, upper)
}

fn vault_revision(conn: &Connection, vault_id: &str) -> i64 {
    conn.query_row(
        "SELECT revision FROM knowledge_vaults WHERE id=?1",
        [vault_id],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Runs `f` in its own write transaction unless the caller already holds one.
fn in_write_tx<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let out = f(&tx)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(out)
}

/// A write of background maintenance. Saves wait for it on the mutation lock,
/// which wakes them at once, not in SQLite's busy handler, which sleeps.
pub(crate) fn maintenance_tx<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    let _mutation = crate::knowledge::operations::lock_writable(conn)?;
    #[cfg(test)]
    let started = Instant::now();
    let out = in_write_tx(conn, f);
    #[cfg(test)]
    LONGEST_HOLD.with(|hold| hold.set(hold.get().max(started.elapsed())));
    out
}

/// Puts the connection's busy timeout back when dropped.
struct NoWait<'a> {
    conn: &'a Connection,
    previous_ms: u64,
}

impl<'a> NoWait<'a> {
    fn new(conn: &'a Connection) -> Result<Self, String> {
        let previous_ms = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())?
            .max(0) as u64;
        conn.busy_timeout(std::time::Duration::ZERO)
            .map_err(|e| e.to_string())?;
        Ok(Self { conn, previous_ms })
    }
}

impl Drop for NoWait<'_> {
    fn drop(&mut self) {
        let _ = self
            .conn
            .busy_timeout(std::time::Duration::from_millis(self.previous_ms));
    }
}

/// The write used by readers: fails at once when another writer holds the lock,
/// and undoes all of `f` on error, also inside the caller's transaction.
fn try_write_tx<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    if conn.is_autocommit() {
        let tx = {
            let _no_wait = NoWait::new(conn)?;
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?
        };
        let out = f(&tx)?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(out);
    }
    let _no_wait = NoWait::new(conn)?;
    conn.execute_batch("SAVEPOINT resolved_edges_read")
        .map_err(|e| e.to_string())?;
    let out = f(conn);
    let end = if out.is_ok() {
        "RELEASE resolved_edges_read"
    } else {
        "ROLLBACK TO resolved_edges_read; RELEASE resolved_edges_read"
    };
    conn.execute_batch(end).map_err(|e| e.to_string())?;
    out
}

fn query_strings(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<String>, String> {
    let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params, |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn maintenance_row(conn: &Connection, vault_id: &str) -> Option<(String, String)> {
    conn.query_row(
        "SELECT state, COALESCE(cursor,'') FROM maintenance_state WHERE vault_id=?1 AND task=?2",
        params![vault_id, RESOLVED_EDGES_TASK],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

fn set_maintenance_state(
    conn: &Connection,
    vault_id: &str,
    state: &str,
    cursor: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES(?1,?2,?3,?4,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
            state=excluded.state, cursor=excluded.cursor, updated_at=excluded.updated_at",
        params![vault_id, RESOLVED_EDGES_TASK, state, cursor],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn ensure_edge_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS resolved_edge_notes(
            note_id TEXT PRIMARY KEY, vault_id TEXT NOT NULL, path TEXT NOT NULL,
            sig TEXT NOT NULL, targets TEXT NOT NULL DEFAULT '[]');
         CREATE INDEX IF NOT EXISTS idx_knowledge_notes_vault_changed
            ON knowledge_notes(vault_id, updated_at, id);
         DROP INDEX IF EXISTS idx_knowledge_notes_vault_updated;",
    )
    .and_then(|()| conn.execute_batch(EDGE_JOBS_SCHEMA))
    .map_err(|e| e.to_string())
}

pub(crate) fn aliases_for_note(conn: &Connection, note_path: &str, note_id: &str) -> Vec<String> {
    query_strings(
        conn,
        "SELECT alias FROM aliases
         WHERE note_id IN (?1,?2) AND alias IS NOT NULL AND trim(alias)!=''
         ORDER BY alias COLLATE NOCASE",
        &[&note_path, &note_id],
    )
    .unwrap_or_default()
}

/// Every `target_key` under which a link to this note may be stored.
fn note_link_keys(path: &str, title: &str, aliases: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = [title, path]
        .into_iter()
        .chain(aliases.iter().map(String::as_str))
        .map(link_target_key)
        .filter(|key| !key.is_empty())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

fn raw_targets_for_source(
    conn: &Connection,
    source_id: &str,
    source_path: &str,
) -> Result<Vec<String>, String> {
    let mut raw = query_strings(
        conn,
        "SELECT DISTINCT target_ref FROM knowledge_edges WHERE source=?1",
        &[&source_id],
    )?;
    if crate::knowledge::table_exists(conn, "links") {
        raw.extend(query_strings(
            conn,
            "SELECT DISTINCT target FROM links WHERE source=?1",
            &[&source_path],
        )?);
    }
    let mut seen = HashSet::new();
    raw.retain(|target| {
        let key = clean_ref_target(target).to_lowercase();
        !key.is_empty() && seen.insert(key)
    });
    Ok(raw)
}

/// Canonical targets of one note's explicit links: note paths, plus the cleaned
/// target text of links that resolve to nothing.
fn resolve_outgoing(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    source_id: &str,
    source_path: &str,
    known: Option<&KnownKeys>,
    memo: Option<&TitleMemo>,
) -> Result<Vec<String>, String> {
    let raw = raw_targets_for_source(conn, source_id, source_path)?;
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = resolve_refs(conn, vault_id, root, Some(source_path), &raw, router, known, memo)?;
    let source_key = crate::path_util::compare_key(source_path);
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for (raw, item) in raw.iter().zip(resolved) {
        let target = if item.exists {
            let abs = crate::path_util::path_id(Path::new(&item.path));
            if crate::path_util::compare_key(&abs) == source_key {
                continue;
            }
            abs
        } else {
            if citation_target(raw) {
                continue;
            }
            let ghost = clean_ref_target(raw);
            match router {
                Some(router) if ghost.contains('/') => router.remap_logical_rel(&ghost),
                _ => ghost,
            }
        };
        if !target.is_empty() && seen.insert(target.to_lowercase()) {
            out.push(target);
        }
    }
    Ok(out)
}

/// The undirected degree of one node inside one vault.
fn node_degree(conn: &Connection, range: &(String, String), node: &str) -> Result<i64, String> {
    conn.prepare_cached(
        "SELECT count(*) FROM (
            SELECT target FROM resolved_graph_edges WHERE source=?1 AND ?1>=?2 AND ?1<?3
            UNION
            SELECT source FROM resolved_graph_edges WHERE target=?1 AND source>=?2 AND source<?3)",
    )
    .and_then(|mut stmt| stmt.query_row(params![node, range.0, range.1], |r| r.get(0)))
    .map_err(|e| e.to_string())
}

/// Recounts the undirected degree of one node inside one vault.
fn update_graph_node_degree(
    conn: &Connection,
    vault_id: &str,
    range: &(String, String),
    node: &str,
) -> Result<(), String> {
    let degree = node_degree(conn, range, node)?;
    set_graph_node_degree(conn, vault_id, node, degree)
}

fn set_graph_node_degree(
    conn: &Connection,
    vault_id: &str,
    node: &str,
    degree: i64,
) -> Result<(), String> {
    if degree == 0 {
        conn.prepare_cached("DELETE FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2")
            .and_then(|mut stmt| stmt.execute(params![vault_id, node]))
    } else {
        conn.prepare_cached(
            "INSERT INTO graph_node_degree(vault_id,note_id,degree) VALUES(?1,?2,?3)
             ON CONFLICT(vault_id,note_id) DO UPDATE SET degree=excluded.degree",
        )
        .and_then(|mut stmt| stmt.execute(params![vault_id, node, degree]))
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Recounts a degree without reading more than a few links: the count of a
/// much linked node is left to a job, which reads outside the write lock.
fn refresh_degree(
    conn: &Connection,
    vault_id: &str,
    range: &(String, String),
    node: &str,
) -> Result<(), String> {
    let error = |e: rusqlite::Error| e.to_string();
    for sql in [
        "SELECT count(*) FROM (SELECT 1 FROM resolved_graph_edges WHERE source=?1 LIMIT ?2)",
        "SELECT count(*) FROM (SELECT 1 FROM resolved_graph_edges WHERE target=?1 LIMIT ?2)",
    ] {
        let links: i64 = conn
            .prepare_cached(sql)
            .and_then(|mut stmt| {
                stmt.query_row(params![node, DEGREE_AT_ONCE + 1], |r| r.get(0))
            })
            .map_err(error)?;
        if links > DEGREE_AT_ONCE {
            return add_job(conn, vault_id, JOB_DEGREE, node);
        }
    }
    // Exact now: a count still waiting to be written must not replace it.
    conn.prepare_cached(
        "DELETE FROM resolved_edge_jobs WHERE vault_id=?1 AND kind=?2 AND value=?3",
    )
    .and_then(|mut stmt| stmt.execute(params![vault_id, JOB_DEGREE, node]))
    .map_err(error)?;
    update_graph_node_degree(conn, vault_id, range, node)
}

/// What maintenance still has to resolve again, one row for each reason.
pub(crate) const EDGE_JOBS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS resolved_edge_jobs(
    vault_id TEXT NOT NULL, kind INTEGER NOT NULL, value TEXT NOT NULL,
    after TEXT NOT NULL DEFAULT '', gen INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(vault_id, kind, value))";
/// One note, by id.
const JOB_NOTE: i64 = 0;
/// The notes with a link under a key.
const JOB_KEY: i64 = 1;
/// The notes with a resolved edge to a path.
const JOB_TARGET: i64 = 2;
/// The notes with a link under a key that is written with folders.
const JOB_PATH_LINKS: i64 = 3;
/// The degree of a node with too many links to count in a write. Last, so it
/// is counted once after the edges have settled.
const JOB_DEGREE: i64 = 4;

/// Links in one direction up to which a degree is counted on the spot.
const DEGREE_AT_ONCE: i64 = 64;
/// Degrees of much linked nodes counted in one step.
const DEGREE_JOBS: usize = 20;
/// The longest a step goes on writing what it resolved.
const APPLY_BUDGET: Duration = Duration::from_millis(40);
/// Between maintenance steps. Longer than the 25 ms SQLite's busy handler
/// sleeps at first, so a writer outside the mutation lock gets a turn too.
pub(crate) const STEP_PAUSE: Duration = Duration::from_millis(30);
#[cfg(test)]
thread_local! {
    /// The longest this thread has held a maintenance write transaction.
    static LONGEST_HOLD: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Notes resolved in one step, whatever they link to.
const JOB_SOURCES: usize = 100;
/// Jobs finished in one step.
const JOB_COUNT: usize = 200;
/// Links under a key looked through in one step for those written with folders.
const JOB_SCAN: usize = 2000;
/// Changed notes replayed in one transaction.
const REPLAY_NOTES: usize = 200;

/// Asks for a job, from its start if it is already under way.
fn add_job(conn: &Connection, vault_id: &str, kind: i64, value: &str) -> Result<(), String> {
    // A new job gets a random generation, so that it is not taken for a
    // finished one that was read before.
    conn.prepare_cached(
        "INSERT INTO resolved_edge_jobs(vault_id,kind,value,gen) VALUES(?1,?2,?3,random()>>2)
         ON CONFLICT(vault_id,kind,value) DO UPDATE SET after='', gen=gen+1",
    )
    .and_then(|mut stmt| stmt.execute(params![vault_id, kind, value]))
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn exists(conn: &Connection, sql: &str, values: &[&dyn rusqlite::ToSql]) -> Result<bool, String> {
    conn.prepare_cached(sql)
        .and_then(|mut stmt| stmt.exists(values))
        .map_err(|e| e.to_string())
}

/// Whether links are still to be resolved again, not only degrees counted.
fn link_jobs_pending(conn: &Connection, vault_id: &str) -> bool {
    exists(
        conn,
        "SELECT 1 FROM resolved_edge_jobs WHERE vault_id=?1 AND kind<?2 LIMIT 1",
        &[&vault_id, &JOB_DEGREE],
    )
    .unwrap_or(false)
}

fn jobs_pending(conn: &Connection, vault_id: &str) -> bool {
    exists(
        conn,
        "SELECT 1 FROM resolved_edge_jobs WHERE vault_id=?1 LIMIT 1",
        &[&vault_id],
    )
    .unwrap_or(false)
}

/// Whether links under `key` can name more than this note, so that where it is
/// decides which one they mean.
fn shared_key(
    conn: &Connection,
    vault_id: &str,
    key: &str,
    note_id: &str,
    path: &str,
) -> Result<bool, String> {
    Ok(exists(
        conn,
        "SELECT 1 FROM knowledge_notes
         WHERE vault_id=?1 AND deleted=0 AND title=?2 COLLATE NOCASE AND id<>?3 LIMIT 1",
        &[&vault_id, &key, &note_id],
    )? || (crate::knowledge::table_exists(conn, "aliases")
        && exists(
            conn,
            "SELECT 1 FROM aliases WHERE alias=?1 COLLATE NOCASE AND note_id NOT IN (?2,?3) LIMIT 1",
            &[&key, &path, &note_id],
        )?))
}

/// Records how a note can be linked to and asks for the links that may now
/// resolve differently.
fn record_note_identity(
    conn: &Connection,
    vault_id: &str,
    range: &(String, String),
    note_id: &str,
    path: &str,
    title: &str,
    deleted: bool,
) -> Result<(), String> {
    // The note's own links.
    add_job(conn, vault_id, JOB_NOTE, note_id)?;
    let keys = note_link_keys(path, title, &aliases_for_note(conn, path, note_id));
    let sig = serde_json::json!([path, deleted, keys]).to_string();
    let old: Option<(String, String)> = conn
        .prepare_cached("SELECT path, sig FROM resolved_edge_notes WHERE note_id=?1")
        .and_then(|mut stmt| {
            stmt.query_row([note_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
        })
        .map_err(|e| e.to_string())?;
    if old.as_ref().is_some_and(|(_, old)| *old == sig) {
        return Ok(());
    }
    conn.prepare_cached(
        "INSERT INTO resolved_edge_notes(note_id,vault_id,path,sig) VALUES(?1,?2,?3,?4)
         ON CONFLICT(note_id) DO UPDATE SET path=excluded.path, sig=excluded.sig",
    )
    .and_then(|mut stmt| stmt.execute(params![note_id, vault_id, path, sig]))
    .map_err(|e| e.to_string())?;
    let mut all_keys: HashSet<String> = keys.iter().cloned().collect();
    let mut old_path = None;
    // Only the folder differs: most links mean what they meant.
    let mut moved = false;
    if let Some((previous, old_sig)) = old {
        let value: serde_json::Value = serde_json::from_str(&old_sig).unwrap_or_default();
        let old_keys: Vec<String> =
            serde_json::from_value(value[2].clone()).unwrap_or_default();
        moved = !deleted && value[1] == serde_json::Value::Bool(false) && old_keys == keys;
        all_keys.extend(old_keys);
        if previous != path {
            // A new note may already have the old path.
            if !exists(
                conn,
                "SELECT 1 FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                &[&vault_id, &previous],
            )? {
                conn.prepare_cached("DELETE FROM resolved_graph_edges WHERE source=?1")
                    .and_then(|mut stmt| stmt.execute([&previous]))
                    .map_err(|e| e.to_string())?;
            }
            refresh_degree(conn, vault_id, range, &previous)?;
            refresh_degree(conn, vault_id, range, path)?;
            old_path = Some(previous);
        }
    }
    for target in [Some(path), old_path.as_deref()].into_iter().flatten() {
        // A move has usually re-pointed the edges to the old path already.
        if moved && target == path {
            continue;
        }
        if exists(
            conn,
            "SELECT 1 FROM resolved_graph_edges WHERE target=?1 LIMIT 1",
            &[&target],
        )? {
            add_job(conn, vault_id, JOB_TARGET, target)?;
        }
    }
    for key in &all_keys {
        if !exists(
            conn,
            "SELECT 1 FROM knowledge_edge_targets WHERE target_key=?1 LIMIT 1",
            &[key],
        )? {
            continue;
        }
        let narrow = moved
            && crate::knowledge::link_target_key(title) == crate::knowledge::link_target_key(path)
            && !shared_key(conn, vault_id, key, note_id, path)?;
        add_job(
            conn,
            vault_id,
            if narrow { JOB_PATH_LINKS } else { JOB_KEY },
            key,
        )?;
    }
    Ok(())
}

/// A part of one job: the notes to resolve, and where the job goes on.
struct JobPart {
    kind: i64,
    value: String,
    gen: i64,
    /// `None` when this part ends the job.
    after: Option<String>,
    /// The notes it names, each with where the job goes on behind it.
    sources: Vec<(String, Option<String>)>,
}

fn job_part(
    conn: &Connection,
    vault_id: &str,
    kind: i64,
    value: &str,
    after: &str,
    room: usize,
    sources: &mut Vec<(String, Option<String>)>,
) -> Result<Option<String>, String> {
    let error = |e: rusqlite::Error| e.to_string();
    match kind {
        JOB_NOTE => {
            sources.push((value.to_string(), None));
            Ok(None)
        }
        JOB_KEY => {
            let found = query_strings(
                conn,
                "SELECT DISTINCT source FROM knowledge_edge_targets
                 WHERE target_key=?1 AND source>?2 ORDER BY source LIMIT ?3",
                &[&value, &after, &(room as i64)],
            )?;
            let next = (found.len() == room).then(|| found[room - 1].clone());
            sources.extend(found.into_iter().map(|source| (source.clone(), Some(source))));
            Ok(next)
        }
        JOB_PATH_LINKS => {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT source, max(instr(target_ref,'/')+instr(target_ref,char(92)))
                     FROM knowledge_edge_targets
                     WHERE target_key=?1 AND source>?2 GROUP BY source ORDER BY source",
                )
                .map_err(error)?;
            let mut rows = stmt.query(params![value, after]).map_err(error)?;
            let (mut scanned, mut found) = (0, 0);
            while let Some(row) = rows.next().map_err(error)? {
                let source: String = row.get(0).map_err(error)?;
                scanned += 1;
                if row.get::<_, i64>(1).map_err(error)? > 0 {
                    sources.push((source.clone(), Some(source.clone())));
                    found += 1;
                }
                if found == room || scanned == JOB_SCAN {
                    return Ok(Some(source));
                }
            }
            Ok(None)
        }
        _ => {
            let after: i64 = after.parse().unwrap_or(0);
            let mut stmt = conn
                .prepare_cached(
                    "SELECT rowid, source FROM resolved_graph_edges
                     WHERE target=?1 AND rowid>?2 ORDER BY rowid LIMIT ?3",
                )
                .map_err(error)?;
            let rows = stmt
                .query_map(params![value, after, room as i64], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            let next = (rows.len() == room).then(|| rows[room - 1].0.to_string());
            let mut note = conn
                .prepare_cached("SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2")
                .map_err(error)?;
            for (rowid, path) in rows {
                if let Some(id) = note
                    .query_row(params![vault_id, path], |r| r.get(0))
                    .optional()
                    .map_err(error)?
                {
                    sources.push((id, Some(rowid.to_string())));
                }
            }
            Ok(next)
        }
    }
}

/// A note as it was read to be resolved, and what its links now lead to.
struct Resolved {
    id: String,
    path: String,
    revision: i64,
    deleted: bool,
    targets: Vec<String>,
}

/// What a step read and worked out before it takes the write lock.
#[derive(Default)]
struct Work {
    parts: Vec<JobPart>,
    resolved: Vec<Resolved>,
    /// Much linked nodes: path, job generation and degree.
    degrees: Vec<(String, i64, i64)>,
}

/// Resolves the links of the notes `ids` as they are now.
fn resolve_notes<'a>(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    ids: impl Iterator<Item = &'a String>,
) -> Result<Vec<Resolved>, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let memo = TitleMemo::default();
    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let note: Option<(String, i64, bool)> = conn
            .prepare_cached(
                "SELECT path, revision, deleted<>0 FROM knowledge_notes WHERE id=?1 AND vault_id=?2",
            )
            .and_then(|mut stmt| {
                stmt.query_row(params![id, vault_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()
            })
            .map_err(error)?;
        let Some((path, revision, deleted)) = note else {
            continue;
        };
        let targets = if deleted {
            Vec::new()
        } else {
            resolve_outgoing(conn, vault_id, root, router, id, &path, None, Some(&memo))?
        };
        resolved.push(Resolved { id: id.clone(), path, revision, deleted, targets });
    }
    Ok(resolved)
}

/// Reads the next parts of the queued jobs and resolves their notes; with none
/// left to resolve, counts the next degrees.
fn resolve_jobs(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    most: usize,
) -> Result<Work, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let jobs: Vec<(i64, String, String, i64)> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT kind, value, after, gen FROM resolved_edge_jobs
                 WHERE vault_id=?1 ORDER BY kind, value LIMIT ?2",
            )
            .map_err(error)?;
        let rows = stmt
            .query_map(params![vault_id, JOB_COUNT as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(error)?;
        rows.collect::<Result<_, _>>().map_err(error)?
    };
    let mut work = Work::default();
    let mut named = 0;
    let range = vault_path_range(root);
    for (kind, value, after, gen) in jobs {
        if kind == JOB_DEGREE {
            if !work.parts.is_empty() || work.degrees.len() == DEGREE_JOBS {
                break;
            }
            let degree = node_degree(conn, &range, &value)?;
            work.degrees.push((value, gen, degree));
            continue;
        }
        let room = most.min(JOB_SOURCES).saturating_sub(named);
        if room == 0 {
            break;
        }
        let mut sources = Vec::new();
        let after = job_part(conn, vault_id, kind, &value, &after, room, &mut sources)?;
        let unfinished = after.is_some();
        named += sources.len();
        work.parts.push(JobPart { kind, value, gen, after, sources });
        if unfinished {
            break;
        }
    }
    let ids = work.parts.iter().flat_map(|part| part.sources.iter().map(|(id, _)| id));
    work.resolved = resolve_notes(conn, vault_id, root, router, ids)?;
    Ok(work)
}

/// Writes what [`resolve_jobs`] found, unless a note or job changed since, and
/// recounts every node that gained or lost a neighbour. Stops after `budget`
/// once a note's edges have changed; each job goes on behind the last of its
/// notes written here. True when it stopped for time: the same work can then be
/// written again, which passes over what is already in place.
fn apply_jobs(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    work: &Work,
    budget: Duration,
) -> Result<bool, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let range = vault_path_range(root);
    let started = Instant::now();
    let mut changed = 0;
    let mut out_of_time = false;
    // Resolved notes this transaction leaves for a later one.
    let mut left: HashSet<&str> = HashSet::new();
    for note in &work.resolved {
        if changed > 0 && started.elapsed() >= budget {
            left.insert(&note.id);
            out_of_time = true;
            continue;
        }
        let same = exists(
            conn,
            "SELECT 1 FROM knowledge_notes WHERE id=?1 AND path=?2 AND revision=?3",
            &[&note.id, &note.path, &note.revision],
        )?;
        if !same {
            left.insert(&note.id);
            continue;
        }
        // A new note may have the path of a deleted one: its edges stay.
        if note.deleted
            && exists(
                conn,
                "SELECT 1 FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
                &[&vault_id, &note.path],
            )?
        {
            continue;
        }
        let current = query_strings(conn, TARGETS_OF_SOURCE_SQL, &[&note.path])?;
        let remembered: Vec<String> = conn
            .prepare_cached("SELECT targets FROM resolved_edge_notes WHERE note_id=?1")
            .and_then(|mut stmt| {
                stmt.query_row([&note.id], |r| r.get::<_, String>(0))
                    .optional()
            })
            .map_err(error)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let new: HashSet<&String> = note.targets.iter().collect();
        let held: HashSet<&String> = current.iter().collect();
        if held == new && remembered.iter().all(|target| new.contains(target)) {
            if remembered.len() != new.len() {
                remember(conn, note)?;
            }
            continue;
        }
        if held != new {
            // Only the edges that differ: a note with many links keeps most.
            let mut delete = conn
                .prepare_cached("DELETE FROM resolved_graph_edges WHERE source=?1 AND target=?2")
                .map_err(error)?;
            for target in held.difference(&new) {
                delete.execute(params![note.path, target]).map_err(error)?;
            }
            let mut insert = conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO resolved_graph_edges(source,target) VALUES(?1,?2)",
                )
                .map_err(error)?;
            for target in new.difference(&held) {
                insert.execute(params![note.path, target]).map_err(error)?;
            }
        }
        remember(conn, note)?;
        changed += 1;
        let mut touched: HashSet<&str> = current
            .iter()
            .chain(&remembered)
            .chain(&note.targets)
            .map(String::as_str)
            .collect();
        touched.insert(&note.path);
        for node in touched {
            refresh_degree(conn, vault_id, &range, node)?;
        }
    }
    for part in &work.parts {
        let done = part
            .sources
            .iter()
            .position(|(id, _)| left.contains(id.as_str()))
            .unwrap_or(part.sources.len());
        let after = if done == part.sources.len() {
            part.after.as_ref()
        } else {
            // Nothing of it was written: it stays where it is.
            let Some(after) = done.checked_sub(1).and_then(|last| part.sources[last].1.as_ref())
            else {
                continue;
            };
            Some(after)
        };
        match after {
            Some(after) => {
                conn.prepare_cached(
                    "UPDATE resolved_edge_jobs SET after=?5
                     WHERE vault_id=?1 AND kind=?2 AND value=?3 AND gen=?4",
                )
                .and_then(|mut stmt| {
                    stmt.execute(params![vault_id, part.kind, part.value, part.gen, after])
                })
                .map_err(error)?;
            }
            None => {
                finish_job(conn, vault_id, part.kind, &part.value, part.gen)?;
            }
        }
    }
    for (node, gen, degree) in &work.degrees {
        // Asked for again since it was counted: count it again.
        if finish_job(conn, vault_id, JOB_DEGREE, node, *gen)? {
            set_graph_node_degree(conn, vault_id, node, *degree)?;
        }
    }
    Ok(out_of_time)
}

/// Removes a job that was not asked for again meanwhile.
fn finish_job(
    conn: &Connection,
    vault_id: &str,
    kind: i64,
    value: &str,
    gen: i64,
) -> Result<bool, String> {
    conn.prepare_cached(
        "DELETE FROM resolved_edge_jobs WHERE vault_id=?1 AND kind=?2 AND value=?3 AND gen=?4",
    )
    .and_then(|mut stmt| stmt.execute(params![vault_id, kind, value, gen]))
    .map(|rows| rows > 0)
    .map_err(|e| e.to_string())
}

/// The targets of a note's edges, kept to recount them when they go.
fn remember(conn: &Connection, note: &Resolved) -> Result<(), String> {
    let json = serde_json::to_string(&note.targets).map_err(|e| e.to_string())?;
    conn.prepare_cached("UPDATE resolved_edge_notes SET targets=?2 WHERE note_id=?1")
        .and_then(|mut stmt| stmt.execute(params![note.id, json]))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// One step of the queued jobs: resolved without the write lock, written under
/// it. Returns the notes resolved.
fn jobs_step(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
) -> Result<usize, String> {
    jobs_step_within(conn, vault_id, root, router, APPLY_BUDGET)
}

/// [`jobs_step`] with write transactions of about `budget` each.
fn jobs_step_within(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    budget: Duration,
) -> Result<usize, String> {
    let work = {
        let _read = match conn.is_autocommit() {
            true => Some(conn.unchecked_transaction().map_err(|e| e.to_string())?),
            false => None,
        };
        resolve_jobs(conn, vault_id, root, router, JOB_SOURCES)?
    };
    // Resolving costs far more than writing: all of it is written, in turns.
    while maintenance_tx(conn, |conn| {
        apply_jobs(conn, vault_id, root, &work, budget)
    })? {
        std::thread::sleep(STEP_PAUSE);
    }
    Ok(work.resolved.len())
}

/// Replays one batch of notes changed since the watermark, then works through
/// what that asked for. `inline` readers replay everything or nothing, and
/// resolve at most so many notes themselves.
fn catch_up_step(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    cursor: &str,
    batch: usize,
    inline: Option<usize>,
) -> Result<(usize, bool), String> {
    let mut parts = cursor.splitn(3, '|');
    let seen_revision: i64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
    let since: i64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let after = parts.next().unwrap_or("").to_string();
    let revision = vault_revision(conn, vault_id);
    if revision == seen_revision && after.is_empty() {
        // All changes are replayed: resolve what they asked for. A reader
        // goes on with what is left to maintenance.
        if inline.is_some() || !jobs_pending(conn, vault_id) {
            return Ok((0, true));
        }
        let resolved = jobs_step(conn, vault_id, root, router)?;
        return Ok((resolved, !jobs_pending(conn, vault_id)));
    }
    let apply = |conn: &Connection| {
        let mut rows: Vec<(String, String, String, bool, i64)> = {
            let mut stmt = conn
                .prepare_cached(CHANGED_NOTES_SQL)
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![vault_id, since, after, batch as i64 + 1], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get::<_, i64>(3)? != 0,
                        r.get(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        let behind = link_jobs_pending(conn, vault_id);
        let more = rows.len() > batch;
        if more && inline.is_some() {
            return Ok((0, false, behind, Vec::new()));
        }
        rows.truncate(batch);
        let mut more = more;
        let range = vault_path_range(root);
        let started = Instant::now();
        let mut applied = 0;
        for (id, path, title, deleted, _) in &rows {
            record_note_identity(conn, vault_id, &range, id, path, title, *deleted)?;
            applied += 1;
            if inline.is_none() && (step_over(started, applied) || applied == REPLAY_NOTES) {
                break;
            }
        }
        if applied < rows.len() {
            rows.truncate(applied);
            more = true;
        }
        let next = match rows.last() {
            Some((id, _, _, _, ts)) if more => format!("{seen_revision}|{ts}|{id}"),
            // Timestamps have one-second steps, so the last second is replayed
            // again after the next change.
            Some((_, _, _, _, ts)) => format!("{revision}|{}|", (*ts).min(unix_now() - 1)),
            None => format!("{revision}|{since}|"),
        };
        set_maintenance_state(conn, vault_id, "done", &next)?;
        // Counted by what the jobs name, which takes no title lookups.
        if let Some(most) = inline.filter(|_| !behind) {
            if more_referrers_than(conn, vault_id, most)? {
                // Undo the identity rows so the background pass sees the change.
                return Err("too many referrers for an inline refresh".into());
            }
        }
        let ids = match inline {
            Some(_) => rows.iter().map(|row| row.0.clone()).collect(),
            None => Vec::new(),
        };
        Ok((rows.len(), !more, behind, ids))
    };
    let Some(most) = inline else {
        let (replayed, complete, ..) = maintenance_tx(conn, apply)?;
        return Ok((replayed, complete && !jobs_pending(conn, vault_id)));
    };
    let (replayed, complete, behind, ids) = try_write_tx(conn, apply)?;
    if complete {
        // What cannot be written now is left to maintenance.
        if let Err(error) = resolve_for_reader(conn, vault_id, root, router, behind, &ids, most) {
            log::debug!("links not resolved for a reader: {error}");
        }
    }
    Ok((replayed, complete))
}

/// Whether the queued jobs name more than `most` notes.
fn more_referrers_than(conn: &Connection, vault_id: &str, most: usize) -> Result<bool, String> {
    let jobs: Vec<(i64, String, String)> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT kind, value, after FROM resolved_edge_jobs
                 WHERE vault_id=?1 AND kind<?2 ORDER BY kind, value LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, JOB_DEGREE, most as i64 + 1], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    if jobs.len() > most {
        return Ok(true);
    }
    let mut named = HashSet::new();
    for (kind, value, after) in jobs {
        let mut sources = Vec::new();
        let next = job_part(conn, vault_id, kind, &value, &after, most + 1, &mut sources)?;
        named.extend(sources.into_iter().map(|(id, _)| id));
        if next.is_some() || named.len() > most {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Resolves outside the write lock what a reader has just replayed: all of it,
/// or with other work waiting only the changed notes' own links.
fn resolve_for_reader(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    behind: bool,
    ids: &[String],
    most: usize,
) -> Result<(), String> {
    let write = |work: &Work| {
        try_write_tx(conn, |conn| {
            apply_jobs(conn, vault_id, root, work, Duration::MAX).map(|_| ())
        })
    };
    if behind {
        let mut work = Work::default();
        for id in ids {
            let gen: Option<i64> = conn
                .prepare_cached(
                    "SELECT gen FROM resolved_edge_jobs WHERE vault_id=?1 AND kind=?2 AND value=?3",
                )
                .and_then(|mut stmt| {
                    stmt.query_row(params![vault_id, JOB_NOTE, id], |r| r.get(0))
                        .optional()
                })
                .map_err(|e| e.to_string())?;
            if let Some(gen) = gen {
                work.parts.push(JobPart {
                    kind: JOB_NOTE,
                    value: id.clone(),
                    gen,
                    after: None,
                    sources: vec![(id.clone(), None)],
                });
            }
        }
        let ids = work.parts.iter().map(|part| &part.value);
        work.resolved = resolve_notes(conn, vault_id, root, router, ids)?;
        return write(&work);
    }
    // Bounded, should the notes keep changing under it.
    for _ in 0..most / JOB_SOURCES + 3 {
        if !link_jobs_pending(conn, vault_id) {
            break;
        }
        write(&resolve_jobs(conn, vault_id, root, router, JOB_SOURCES)?)?;
    }
    Ok(())
}

/// True when the watermark is ahead of the clock: notes changed since it was
/// set back would carry earlier timestamps and never be replayed.
fn watermark_from_the_future(cursor: &str) -> bool {
    cursor
        .split('|')
        .nth(1)
        .and_then(|v| v.parse::<i64>().ok())
        .is_some_and(|since| since > unix_now() + 2)
}

/// True when `resolved_graph_edges` and `graph_node_degree` describe the vault
/// as it is now. Replays a small backlog first; otherwise readers must use
/// their own fallback until `rebuild_resolved_edges` has caught up.
pub(crate) fn resolved_edges_current(conn: &Connection, vault_id: &str) -> bool {
    let Some((state, cursor)) = maintenance_row(conn, vault_id) else {
        return false;
    };
    if state != "done" || !edge_targets_ready(conn, vault_id) {
        return false;
    }
    if derived_data_stale(conn, vault_id) || watermark_from_the_future(&cursor) {
        let _ = try_write_tx(conn, |conn| {
            set_maintenance_state(conn, vault_id, "stale", "")
        });
        return false;
    }
    let Ok(root) = root_for_vault(conn, vault_id) else {
        return false;
    };
    matches!(
        catch_up_step(conn, vault_id, &root, None, &cursor, INLINE_CHANGES, Some(INLINE_SOURCES)),
        Ok((_, true))
    )
}

/// Vaults whose graphs were read from a cache that was behind, so that what was
/// shown is replaced once maintenance has caught up.
static SERVED_BEHIND: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn served_behind() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<String>> {
    SERVED_BEHIND.lock().unwrap_or_else(|e| e.into_inner())
}

fn behind_key(conn: &Connection, vault_id: &str) -> String {
    format!("{}|{vault_id}", conn.path().unwrap_or_default())
}

/// Whether the graphs may be read from the edge cache, and if so whether it is
/// behind. A finished build that has changes still to replay is used as it is:
/// resolving the whole vault instead takes minutes in a very large one. Readers
/// of one note's links need [`resolved_edges_current`].
pub(crate) fn graph_edge_rows(conn: &Connection, vault_id: &str) -> Option<bool> {
    if resolved_edges_current(conn, vault_id) {
        if !jobs_pending(conn, vault_id) {
            return Some(false);
        }
    } else {
        let (state, cursor) = maintenance_row(conn, vault_id)?;
        if state != "done"
            || !edge_targets_ready(conn, vault_id)
            || derived_data_stale(conn, vault_id)
            || watermark_from_the_future(&cursor)
        {
            return None;
        }
    }
    served_behind().insert(behind_key(conn, vault_id));
    wake_edge_maintenance();
    Some(true)
}

/// True, once, when graphs were served from a cache that was behind and it has
/// since caught up: the totals are counted again and the graph version moves,
/// so the caller only has to tell the window.
pub(crate) fn graph_cache_caught_up(conn: &Connection, vault_id: &str, root: &Path) -> bool {
    let key = behind_key(conn, vault_id);
    if !served_behind().contains(&key)
        || !resolved_edges_current(conn, vault_id)
        || jobs_pending(conn, vault_id)
    {
        return false;
    }
    served_behind().remove(&key);
    if let Err(error) = crate::graph_api::recount_vault_totals(conn, vault_id, root) {
        log::warn!("graph totals: {error}");
    }
    crate::db::note_graph_changed();
    true
}

/// The app, for readers that are not handed one.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

fn wake_edge_maintenance() {
    if let Some(app) = APP.get() {
        start_edge_maintenance(app);
    }
}

/// One resumable batch of maintenance: the initial (or post-stale) rebuild, or
/// the replay of later changes. Returns `(notes_processed, done)`.
pub(crate) fn rebuild_resolved_edges_step(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: Option<&PathRouter>,
    batch_size: usize,
    build: &mut Option<EdgeBuild>,
) -> Result<(usize, bool), String> {
    if derived_data_stale(conn, vault_id) {
        if maintenance_row(conn, vault_id).is_some() {
            set_maintenance_state(conn, vault_id, "stale", "")?;
        }
        return Ok((0, true));
    }
    if !edge_targets_ready(conn, vault_id) {
        return Ok((0, true));
    }
    let root = if vault_root.as_os_str().is_empty() {
        root_for_vault(conn, vault_id)?
    } else {
        vault_root.to_path_buf()
    };
    let batch_size = batch_size.max(1);
    let row = maintenance_row(conn, vault_id);
    let cursor = match row {
        Some((state, cursor)) if state == "done" && !watermark_from_the_future(&cursor) => {
            return catch_up_step(conn, vault_id, &root, router, &cursor, batch_size, None);
        }
        Some((state, cursor)) if state == "running" => cursor,
        Some((state, cursor)) if state == "degrees" => {
            return count_degrees_step(conn, vault_id, &root, &cursor);
        }
        _ => {
            ensure_edge_schema(conn)?;
            // A full build resolves every note.
            conn.execute("DELETE FROM resolved_edge_jobs WHERE vault_id=?1", [vault_id])
                .map_err(|e| e.to_string())?;
            if !clear_edge_cache_step(conn, vault_id, &root)? {
                return Ok((0, false));
            }
            let start = format!("{}|{}|", vault_revision(conn, vault_id), unix_now() - 1);
            set_maintenance_state(conn, vault_id, "running", &start)?;
            // Keys kept from an earlier build lack the notes added since, and
            // the catch-up of this build does not replay those.
            *build = None;
            start
        }
    };
    // Keys are loaded once per build. A note added later is replayed
    // afterwards, and so are the notes that link to it.
    let build = match build {
        Some(build) => build,
        None => build.insert(EdgeBuild::new(conn, vault_id)?),
    };
    build_edges_step(conn, vault_id, &root, router, &cursor, batch_size, build)
}

/// How long one step of background maintenance keeps a write transaction, once
/// it has done `STEP_MIN` items: a slow machine still makes progress.
const STEP_BUDGET: Duration = Duration::from_millis(30);
const STEP_MIN: usize = 16;

fn step_over(started: Instant, done: usize) -> bool {
    done >= STEP_MIN && started.elapsed() >= STEP_BUDGET
}

/// Empties the vault's edge cache before a full build, one bounded chunk per
/// transaction. False while rows are left; the state then says "clearing".
fn clear_edge_cache_step(conn: &Connection, vault_id: &str, root: &Path) -> Result<bool, String> {
    let range = vault_path_range(root);
    let started = Instant::now();
    loop {
        let more = maintenance_tx(conn, |conn| {
            let edges = conn
                .prepare_cached(
                    "DELETE FROM resolved_graph_edges WHERE rowid IN (SELECT rowid
                     FROM resolved_graph_edges WHERE source>=?1 AND source<?2 LIMIT 500)",
                )
                .and_then(|mut stmt| stmt.execute(params![range.0, range.1]))
                .map_err(|e| e.to_string())?;
            let mut removed = edges;
            let mut more = edges == 500;
            for sql in [
                "DELETE FROM graph_node_degree WHERE rowid IN
                 (SELECT rowid FROM graph_node_degree WHERE vault_id=?1 LIMIT 500)",
                "DELETE FROM resolved_edge_notes WHERE rowid IN
                 (SELECT rowid FROM resolved_edge_notes WHERE vault_id=?1 LIMIT 500)",
            ] {
                let rows = conn
                    .prepare_cached(sql)
                    .and_then(|mut stmt| stmt.execute([vault_id]))
                    .map_err(|e| e.to_string())?;
                removed += rows;
                more |= rows == 500;
            }
            if removed > 0 {
                set_maintenance_state(conn, vault_id, "clearing", "")?;
            }
            Ok(more)
        })?;
        if !more {
            return Ok(true);
        }
        if started.elapsed() >= STEP_BUDGET {
            return Ok(false);
        }
    }
}

struct BuiltNote {
    id: String,
    path: String,
    sig: String,
    targets: Vec<String>,
}

/// What the build stores for each of `notes`, read in one snapshot.
fn resolve_batch(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    known: &KnownKeys,
    notes: &[(String, String, String)],
) -> Result<Vec<BuiltNote>, String> {
    let _read = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction().map_err(|e| e.to_string())?),
        false => None,
    };
    let mut built = Vec::with_capacity(notes.len());
    for (id, path, title) in notes {
        let keys = note_link_keys(path, title, &aliases_for_note(conn, path, id));
        let sig = serde_json::json!([path, false, keys]).to_string();
        let targets = resolve_outgoing(conn, vault_id, root, router, id, path, Some(known), None)?;
        built.push(BuiltNote { id: id.clone(), path: path.clone(), sig, targets });
    }
    Ok(built)
}

/// One batch of the full build. Links are resolved outside the write
/// transaction, so writers wait only for the inserts. A note that changes in
/// between is replayed by the catch-up after the build, like one that changes
/// after its row was written.
fn build_edges_step(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    cursor: &str,
    batch_size: usize,
    build: &mut EdgeBuild,
) -> Result<(usize, bool), String> {
    let mut parts = cursor.splitn(3, '|');
    let revision = parts.next().unwrap_or("0").to_string();
    let since = parts.next().unwrap_or("0").to_string();
    let after = parts.next().unwrap_or("").to_string();
    let batch: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, path, title FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0 AND path>?2
                 ORDER BY path LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, after, batch_size as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let last_batch = batch.len() < batch_size;
    let known = &build.known;
    let built = if build.readers.is_empty() || batch.len() < 2 {
        resolve_batch(conn, vault_id, root, router, known, &batch)?
    } else {
        let share = batch.len().div_ceil(build.readers.len());
        std::thread::scope(|threads| {
            let parts: Vec<_> = batch
                .chunks(share)
                .zip(build.readers.iter_mut())
                .map(|(part, reader)| {
                    threads.spawn(move || {
                        resolve_batch(reader, vault_id, root, router, known, part)
                    })
                })
                .collect();
            let mut built = Vec::with_capacity(batch.len());
            for part in parts {
                built.extend(part.join().map_err(|_| "link resolution failed")??);
            }
            Ok::<_, String>(built)
        })?
    };
    maintenance_tx(conn, |conn| {
        let started = Instant::now();
        let mut written = 0;
        for note in &built {
            let json = serde_json::to_string(&note.targets).map_err(|e| e.to_string())?;
            conn.prepare_cached(
                "INSERT OR REPLACE INTO resolved_edge_notes(note_id,vault_id,path,sig,targets)
                 VALUES(?1,?2,?3,?4,?5)",
            )
            .and_then(|mut stmt| {
                stmt.execute(params![note.id, vault_id, note.path, note.sig, json])
            })
            .map_err(|e| e.to_string())?;
            conn.prepare_cached("DELETE FROM resolved_graph_edges WHERE source=?1")
                .and_then(|mut stmt| stmt.execute([&note.path]))
                .map_err(|e| e.to_string())?;
            let mut insert = conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO resolved_graph_edges(source,target) VALUES(?1,?2)",
                )
                .map_err(|e| e.to_string())?;
            for target in &note.targets {
                insert
                    .execute(params![note.path, target])
                    .map_err(|e| e.to_string())?;
            }
            written += 1;
            if step_over(started, written) {
                break;
            }
        }
        if written == built.len() && last_batch {
            // Degrees are counted once all edges are in, not once per link.
            set_maintenance_state(conn, vault_id, "degrees", &format!("{revision}|{since}|s"))?;
        } else if let Some(last) = built[..written].last() {
            set_maintenance_state(
                conn,
                vault_id,
                "running",
                &format!("{revision}|{since}|{}", last.path),
            )?;
        }
        Ok((written, false))
    })
}

/// Counts the degree of every node with an edge, sources first and then
/// targets. The cursor ends in `s` or `t` and the last node counted.
fn count_degrees_step(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    cursor: &str,
) -> Result<(usize, bool), String> {
    let mut parts = cursor.splitn(3, '|');
    let revision = parts.next().unwrap_or("0").to_string();
    let since = parts.next().unwrap_or("0").to_string();
    let position = parts.next().unwrap_or("s");
    let sources = !position.starts_with('t');
    let after = position.get(1..).unwrap_or("").to_string();
    let range = vault_path_range(root);
    maintenance_tx(conn, |conn| {
        let started = Instant::now();
        let nodes = if sources {
            let from = if after.is_empty() { &range.0 } else { &after };
            query_strings(
                conn,
                "SELECT DISTINCT source FROM resolved_graph_edges
                 WHERE source>?1 AND source<?2 ORDER BY source LIMIT 500",
                &[from, &range.1],
            )?
        } else {
            query_strings(
                conn,
                "SELECT DISTINCT target FROM resolved_graph_edges
                 WHERE target>?1 ORDER BY target LIMIT 500",
                &[&after],
            )?
        };
        let phase = if sources { 's' } else { 't' };
        let mut last = None;
        let mut counted = 0;
        // A target that is also a source was counted with the sources.
        let mut is_source = conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM resolved_graph_edges
                 WHERE source=?1 AND ?1>=?2 AND ?1<?3)",
            )
            .map_err(|e| e.to_string())?;
        for node in &nodes {
            let counted_before = !sources
                && is_source
                    .query_row(params![node, range.0, range.1], |r| r.get::<_, bool>(0))
                    .map_err(|e| e.to_string())?;
            if !counted_before {
                update_graph_node_degree(conn, vault_id, &range, node)?;
            }
            last = Some(node);
            counted += 1;
            if step_over(started, counted) {
                break;
            }
        }
        let next = match last {
            Some(last) if counted < nodes.len() || nodes.len() == 500 => {
                Some(format!("{phase}{last}"))
            }
            _ if sources => Some("t".into()),
            _ => None,
        };
        match next {
            Some(next) => {
                set_maintenance_state(
                    conn,
                    vault_id,
                    "degrees",
                    &format!("{revision}|{since}|{next}"),
                )?;
                Ok((0, false))
            }
            None => {
                set_maintenance_state(conn, vault_id, "done", &format!("{revision}|{since}|"))?;
                // Not done yet: the next step replays what changed meanwhile.
                Ok((0, false))
            }
        }
    })
}

/// Runs `rebuild_resolved_edges_step` until the cache is current or
/// `keep_going` returns false, pausing between steps. Returns the notes
/// processed.
pub(crate) fn maintain_resolved_edges(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: Option<&PathRouter>,
    batch_size: usize,
    pause: Duration,
    mut keep_going: impl FnMut() -> Result<bool, String>,
) -> Result<usize, String> {
    let _cache = crate::db::BulkCache::new(conn)?;
    let mut checkpoints = crate::engine::indexer::CheckpointsOutsideLock::new(conn)?;
    // A step writes far more pages than the 4 MB at which a save would copy
    // them itself.
    checkpoints.saving_interval = Duration::ZERO;
    let mut build = None;
    let mut total = 0usize;
    while keep_going()? {
        let (processed, done) = rebuild_resolved_edges_step(
            conn, vault_id, vault_root, router, batch_size, &mut build,
        )?;
        total += processed;
        if done {
            // Ready before the graph is first opened.
            if resolved_edges_current(conn, vault_id) {
                if let Err(error) = crate::graph_api::keep_vault_totals(conn, vault_id, vault_root) {
                    log::warn!("graph totals: {error}");
                }
            }
            break;
        }
        // No read snapshot is open here, so the log can start over.
        checkpoints.run();
        // Let saves and the indexer take the write lock.
        std::thread::sleep(pause);
    }
    Ok(total)
}

#[cfg(test)]
pub(crate) fn rebuild_resolved_edges(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: Option<&PathRouter>,
    batch_size: usize,
) -> Result<usize, String> {
    maintain_resolved_edges(conn, vault_id, vault_root, router, batch_size, Duration::ZERO, || {
        Ok(true)
    })
}

/// Whether opening the vault takes up its edge maintenance. A vault still
/// waiting for its first index is left alone.
fn due_after_open(conn: &Connection, vault_id: &str) -> bool {
    !crate::vault_tree::first_index_pending(conn, vault_id)
        && exists(
            conn,
            "SELECT 1 FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 LIMIT 1",
            &[&vault_id],
        )
        .unwrap_or(false)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FIRST_INDEXES_LINKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A first index has just completed. Nobody may read the graph for a while, so
/// its links are mapped from now.
pub(crate) fn first_index_completed(app: Option<&tauri::AppHandle>) {
    #[cfg(test)]
    FIRST_INDEXES_LINKED.with(|count| count.set(count.get() + 1));
    if let Some(app) = app {
        resume_edge_maintenance(app);
    }
}

/// Takes up what the last run left queued, without waiting for a reader.
pub(crate) fn resume_edge_maintenance(app: &tauri::AppHandle) {
    let due = crate::knowledge::current(app)
        .and_then(|scope| Ok(due_after_open(&crate::db::init_db(app)?, &scope.vault_id)));
    match due {
        Ok(true) => start_edge_maintenance(app),
        Ok(false) => {}
        Err(error) => log::debug!("edge maintenance not resumed: {error}"),
    }
}

/// Starts background maintenance of the active vault's edge cache. Cheap to
/// call from any reader: one worker at a time, at most one start per 2 s.
pub(crate) fn start_edge_maintenance(app: &tauri::AppHandle) {
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    static LAST: AtomicI64 = AtomicI64::new(0);
    APP.get_or_init(|| app.clone());
    if unix_now() - LAST.load(Ordering::SeqCst) < 2 || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("prism-edge-maintenance".into())
        .spawn(move || {
            // A start for another vault is refused while this thread runs, so
            // it follows the active vault.
            loop {
                let wanted = || crate::knowledge::current(&app).is_ok();
                let done = crate::db::retry_busy(&wanted, || maintain_active_vault(&app));
                if let Err(error) = &done {
                    log::warn!("edge maintenance: {error}");
                }
                let next = crate::knowledge::current(&app).ok().filter(|scope| {
                    done.as_ref().is_ok_and(|vault_id| *vault_id != scope.vault_id)
                        && crate::db::init_db(&app)
                            .is_ok_and(|conn| due_after_open(&conn, &scope.vault_id))
                });
                if next.is_none() {
                    break;
                }
            }
            LAST.store(unix_now(), Ordering::SeqCst);
            RUNNING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Maintenance of the active vault's edges until nothing waits for it, or
/// another vault is opened. Returns the vault it worked on.
fn maintain_active_vault(app: &tauri::AppHandle) -> Result<String, String> {
    let scope = crate::knowledge::current(app)?;
    let conn = crate::db::init_db(app)?;
    let router = crate::relocation::router_from_app(app);
    let same_vault =
        || -> Result<bool, String> { Ok(crate::knowledge::current(app)?.vault_id == scope.vault_id) };
    loop {
        maintain_resolved_edges(
            &conn,
            &scope.vault_id,
            &scope.root,
            None,
            500,
            STEP_PAUSE,
            || Ok(router.active_relocations().is_empty() && same_vault()?),
        )?;
        if graph_cache_caught_up(&conn, &scope.vault_id, &scope.root) {
            // An empty delta with a new graph version reloads an open graph.
            crate::vault_tree::emit_delta_best_effort(
                app,
                Some(&conn),
                &scope.root,
                &crate::vault_tree::vault_root_key(&scope.root),
                crate::vault_tree::VaultTreeDeltaDraft::new("modified"),
            );
        }
        // Waits out a move, and sees it through while a graph shows old links.
        let waiting = !router.active_relocations().is_empty()
            || served_behind().contains(&behind_key(&conn, &scope.vault_id));
        if !waiting || !same_vault()? {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(scope.vault_id)
}

/// All `(source, target)` rows of one vault.
pub(crate) fn resolved_edges_for_vault(
    conn: &Connection,
    root: &Path,
) -> Result<Vec<(String, String)>, String> {
    let range = vault_path_range(root);
    let mut stmt = conn
        .prepare(
            "SELECT source, target FROM resolved_graph_edges
             WHERE source>=?1 AND source<?2 ORDER BY source, target",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![range.0, range.1], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Explicit outgoing links of a note as existing note paths.
pub(crate) fn explicit_target_paths_for_source(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    source_id: &str,
    source_path: &str,
    router: Option<&PathRouter>,
) -> Result<Vec<String>, String> {
    let range = vault_path_range(root);
    let targets = if resolved_edges_current(conn, vault_id) && !link_jobs_pending(conn, vault_id) {
        query_strings(conn, TARGETS_OF_SOURCE_SQL, &[&source_path])?
    } else {
        resolve_outgoing(conn, vault_id, root, router, source_id, source_path, None, None)?
    };
    Ok(targets
        .into_iter()
        .filter(|target| *target >= range.0 && *target < range.1)
        .collect())
}

/// Whether a queued job may still change which notes link to this one.
fn jobs_touch(conn: &Connection, vault_id: &str, path: &str, keys: &HashSet<String>) -> bool {
    if !jobs_pending(conn, vault_id) {
        return false;
    }
    let touches = || -> Result<bool, String> {
        for key in keys {
            if exists(
                conn,
                "SELECT 1 FROM resolved_edge_jobs WHERE vault_id=?1 AND kind IN (1,3) AND value=?2",
                &[&vault_id, key],
            )? || exists(
                conn,
                "SELECT 1 FROM resolved_edge_jobs j CROSS JOIN knowledge_edge_targets t
                   ON t.target_key=?2 AND t.source=j.value
                 WHERE j.vault_id=?1 AND j.kind=0 LIMIT 1",
                &[&vault_id, key],
            )? {
                return Ok(true);
            }
        }
        exists(
            conn,
            "SELECT 1 FROM resolved_edge_jobs WHERE vault_id=?1 AND kind=2 AND value=?2",
            &[&vault_id, &path],
        )
    };
    touches().unwrap_or(true)
}

/// Resolved explicit backlinks of a note: `(source path, source title, line)`,
/// one per linking note, ordered by source path.
pub(crate) fn incoming_explicit_edges(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    target_path: &str,
    target_title: &str,
    aliases: &[String],
    router: Option<&PathRouter>,
) -> Result<Vec<(String, String, i64)>, String> {
    let keys: HashSet<String> = note_link_keys(target_path, target_title, aliases)
        .into_iter()
        .collect();
    let mut out: BTreeMap<String, (String, i64)> = BTreeMap::new();
    if resolved_edges_current(conn, vault_id) && !jobs_touch(conn, vault_id, target_path, &keys)
    {
        let range = vault_path_range(root);
        // The index on targets does not hold the sources: each is a row of the
        // table, spread over the file.
        let rowids: Vec<i64> = conn
            .prepare_cached("SELECT rowid FROM resolved_graph_edges WHERE target=?1")
            .and_then(|mut stmt| stmt.query_map([target_path], |r| r.get(0))?.collect())
            .map_err(|e| e.to_string())?;
        let mut lap = crate::engine::laps::Lap::start();
        crate::knowledge::search::read_ahead(conn, &rowids, |c, rowids| {
            let mut row = c.prepare("SELECT source FROM resolved_graph_edges WHERE rowid=?1")?;
            for rowid in rowids {
                row.query_row([rowid], |_| Ok(())).optional()?;
            }
            Ok(())
        });
        let mut sources = query_strings(
            conn,
            SOURCES_OF_TARGET_SQL,
            &[&target_path, &range.0, &range.1],
        )?;
        sources.retain(|source| source != target_path);
        lap.mark("link sources");
        let lines = match lines_of_many_sources(conn, vault_id, &keys, &sources, false) {
            Some(lines) => lines,
            None => lines_of_sources(conn, vault_id, &keys, &sources),
        }?;
        for (source, title, line) in lines {
            out.insert(source, (title, line));
        }
        lap.mark("link lines");
    } else {
        // Candidates grouped by source note: (path, title) -> [(ref, line)].
        let mut candidates: BTreeMap<(String, String), Vec<(String, i64)>> = BTreeMap::new();
        let mut add = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<(), String> {
            let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
            let mut rows = stmt.query(params).map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let target: String = row.get(0).map_err(|e| e.to_string())?;
                if !keys.contains(&link_target_key(&clean_ref_target(&target))) {
                    continue;
                }
                let path: String = row.get(1).map_err(|e| e.to_string())?;
                let title: String = row.get(2).map_err(|e| e.to_string())?;
                let line: i64 = row.get(3).map_err(|e| e.to_string())?;
                candidates
                    .entry((path, title))
                    .or_default()
                    .push((target, line));
            }
            Ok(())
        };
        if edge_targets_ready(conn, vault_id) {
            for key in &keys {
                add(
                    "SELECT t.target_ref, n.path, n.title,
                            COALESCE((SELECT min(e.start_line) FROM knowledge_edges e
                                      WHERE e.source_block=t.source_block AND e.target_ref=t.target_ref),1)
                     FROM knowledge_edge_targets t
                     CROSS JOIN knowledge_notes n ON n.id=t.source AND n.vault_id=?1 AND n.deleted=0
                     WHERE t.target_key=?2",
                    &[&vault_id, key],
                )?;
            }
        } else {
            // Target keys are still being built: read this vault's links.
            add(
                "SELECT e.target_ref, n.path, n.title, e.start_line
                 FROM knowledge_notes n CROSS JOIN knowledge_edges e ON e.source=n.id
                 WHERE n.vault_id=?1 AND n.deleted=0",
                &[&vault_id],
            )?;
        }
        if crate::knowledge::table_exists(conn, "links")
            && !edge_targets_ready(conn, vault_id)
        {
            let range = vault_path_range(root);
            add(
                "SELECT l.target, n.path, n.title, 1
                 FROM links l JOIN knowledge_notes n ON n.path=l.source AND n.vault_id=?1 AND n.deleted=0
                 WHERE l.source>=?2 AND l.source<?3",
                &[&vault_id, &range.0, &range.1],
            )?;
        }
        let target_key = crate::path_util::compare_key(target_path);
        for ((source, title), mut refs) in candidates {
            if crate::path_util::compare_key(&source) == target_key {
                continue;
            }
            refs.sort_by_key(|(_, line)| *line);
            let raw: Vec<String> = refs.iter().map(|(target, _)| target.clone()).collect();
            let resolved =
                resolve_note_refs_with_conn(conn, vault_id, root, Some(&source), &raw, router)?;
            let hit = refs.iter().zip(resolved).find(|(_, item)| {
                item.exists && crate::path_util::compare_key(&item.path) == target_key
            });
            if let Some(((_, line), _)) = hit {
                out.insert(source, (title, *line));
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|(source, (title, line))| (source, title, line))
        .collect())
}

/// The title of each of `sources` that is still a note of the vault, with the
/// line of its first link matching one of `keys`.
fn lines_of_sources(
    conn: &Connection,
    vault_id: &str,
    keys: &HashSet<String>,
    sources: &[String],
) -> Result<Vec<(String, String, i64)>, String> {
    let mut note = conn
        .prepare_cached(
            "SELECT id, title FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0",
        )
        .map_err(|e| e.to_string())?;
    let mut lines = conn
        .prepare_cached(
            "SELECT target_ref, start_line FROM knowledge_edges WHERE source=?1 ORDER BY start_line",
        )
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(sources.len());
    for source in sources {
        let Some((id, title)) = note
            .query_row(params![vault_id, source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        let mut rows = lines.query([&id]).map_err(|e| e.to_string())?;
        let mut line = 1;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let target: String = row.get(0).map_err(|e| e.to_string())?;
            if keys.contains(&link_target_key(&clean_ref_target(&target))) {
                line = row.get(1).map_err(|e| e.to_string())?;
                break;
            }
        }
        out.push((source.clone(), title, line));
    }
    Ok(out)
}

/// From this many sources on, their lookups are shared among connections, when
/// a sample shows that they come from disk. From memory one connection is as
/// fast as several.
const MANY_SOURCES: usize = 512;
const SAMPLE_SOURCES: usize = 32;
const CACHED_SOURCE: Duration = Duration::from_micros(150);
const SOURCE_READERS: usize = 8;

/// `lines_of_sources` for a note that very many link to, on several
/// connections at once. `None` when that is not worth it or not possible: few
/// sources, a database without a file, changes of this connection that others
/// cannot see yet, sources already in memory, or a connection that does not
/// open. `always` shares them however fast the sample is.
fn lines_of_many_sources(
    conn: &Connection,
    vault_id: &str,
    keys: &HashSet<String>,
    sources: &[String],
    always: bool,
) -> Option<Result<Vec<(String, String, i64)>, String>> {
    if sources.len() < MANY_SOURCES || !conn.is_autocommit() {
        return None;
    }
    let path = conn.path().filter(|path| !path.is_empty())?.to_string();
    let step = sources.len() / SAMPLE_SOURCES;
    let sample: Vec<String> = (0..SAMPLE_SOURCES)
        .map(|i| sources[i * step].clone())
        .collect();
    let started = Instant::now();
    if let Err(error) = lines_of_sources(conn, vault_id, keys, &sample) {
        return Some(Err(error));
    }
    if !always && started.elapsed() < CACHED_SOURCE * SAMPLE_SOURCES as u32 {
        return None;
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let readers: Vec<Connection> = (0..SOURCE_READERS)
        .map(|_| {
            let reader = Connection::open_with_flags(&path, flags)?;
            reader.busy_timeout(Duration::from_secs(5))?;
            reader.execute_batch("PRAGMA cache_size=-1024; PRAGMA mmap_size=134217728;")?;
            Ok(reader)
        })
        .collect::<rusqlite::Result<_>>()
        .ok()?;
    let chunks = sources.chunks(sources.len().div_ceil(SOURCE_READERS));
    Some(std::thread::scope(|scope| {
        let running: Vec<_> = readers
            .into_iter()
            .zip(chunks)
            .map(|(reader, chunk)| {
                scope.spawn(move || lines_of_sources(&reader, vault_id, keys, chunk))
            })
            .collect();
        let mut out = Vec::with_capacity(sources.len());
        for thread in running {
            out.extend(thread.join().map_err(|_| "backlink reader failed".to_string())??);
        }
        Ok(out)
    }))
}

/// `find_notes_by_title`: every note whose title or alias equals `title`,
/// ignoring ASCII case, ordered by vault-relative path.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NoteTitleMatch {
    pub path: String,
    pub relative_path: String,
    pub title: String,
}

const NOTES_BY_TITLE_SQL: &str = "SELECT path, title FROM (
        SELECT n.path AS path, n.title AS title FROM knowledge_notes n
         WHERE n.vault_id=?1 AND n.deleted=0 AND n.title=?2 COLLATE NOCASE
        UNION
        SELECT n.path, n.title FROM aliases a
         CROSS JOIN knowledge_notes n ON n.path=a.note_id
         WHERE a.alias=?2 COLLATE NOCASE AND n.vault_id=?1 AND n.deleted=0)
     ORDER BY path LIMIT ?3";

pub(crate) fn notes_by_title(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    title: &str,
    limit: usize,
) -> Result<Vec<NoteTitleMatch>, String> {
    let title = title.trim();
    if title.is_empty() {
        return Ok(Vec::new());
    }
    let root_key = vault_root_key(root);
    let mut stmt = conn
        .prepare_cached(NOTES_BY_TITLE_SQL)
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![vault_id, title, limit.clamp(1, 200) as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let (path, title) = row.map_err(|e| e.to_string())?;
        let Some(relative_path) = relative_slashes(root, Path::new(&path))
            .or_else(|| relative_slashes_from_key(&root_key, &path))
        else {
            continue;
        };
        out.push(NoteTitleMatch {
            path,
            relative_path,
            title,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn find_notes_by_title(
    app: tauri::AppHandle,
    title: String,
    limit: Option<usize>,
) -> Result<Vec<NoteTitleMatch>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before looking up notes".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        notes_by_title(
            &conn,
            &scope.vault_id,
            &scope.root,
            &title,
            limit.unwrap_or(50),
        )
        .map_err(|e| format!("STORAGE_ERROR: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
pub(crate) fn mark_edge_targets_ready(conn: &Connection, vault_id: &str) {
    crate::knowledge::schema::run_edge_targets(conn, vault_id, 1000, || true, |_| {}).unwrap();
}

/// What background maintenance does: link keys first, then resolved edges.
#[cfg(test)]
pub(crate) fn finish_maintenance(conn: &Connection, vault_id: &str, root: &Path) {
    mark_edge_targets_ready(conn, vault_id);
    rebuild_resolved_edges(conn, vault_id, root, None, 100).unwrap();
}

/// Runs maintenance and checks that the incrementally kept edges and degrees
/// equal a rebuild from scratch. Returns `(edges, degrees)`.
#[cfg(test)]
pub(crate) fn checked_edge_cache(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> (Vec<(String, String)>, Vec<(String, i64)>) {
    let snapshot = || {
        assert!(resolved_edges_current(conn, vault_id));
        let edges = resolved_edges_for_vault(conn, root).unwrap();
        let mut stmt = conn
            .prepare("SELECT note_id,degree FROM graph_node_degree WHERE vault_id=?1 ORDER BY 1")
            .unwrap();
        let degrees: Vec<(String, i64)> = stmt
            .query_map([vault_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        (edges, degrees)
    };
    finish_maintenance(conn, vault_id, root);
    let kept = snapshot();
    set_maintenance_state(conn, vault_id, "stale", "").unwrap();
    finish_maintenance(conn, vault_id, root);
    assert_eq!(kept, snapshot(), "incremental maintenance differs from a rebuild");
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use std::path::PathBuf;

    fn add_note(
        conn: &Connection,
        vault_id: &str,
        root: &Path,
        rel: &str,
        content: &str,
        aliases: &[String],
    ) -> String {
        let abs = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&abs, content).unwrap();
        let abs_id = crate::path_util::path_id(&abs);
        crate::knowledge::sync(conn, vault_id, &abs_id, content).unwrap();
        let title = Path::new(rel)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let parent_rel = crate::vault_tree::parent_rel_of(rel);
        db::upsert_note_with_stat(
            conn,
            &abs_id,
            &title,
            &abs_id,
            aliases,
            None,
            None,
            Some(&parent_rel),
        )
        .unwrap();
        db::update_links_flat(conn, &abs_id, &db::extract_applied_links(content)).unwrap();
        abs_id
    }

    fn fixture() -> (tempfile::TempDir, Connection, String, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let database = db::Database::open(":memory:").unwrap();
        let vault_id = crate::knowledge::vault(&database.conn, &root).unwrap();
        (dir, database.conn, vault_id, root)
    }

    #[test]
    fn a_much_linked_note_reads_the_same_sources_on_several_connections() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::Database::open(dir.path().join("hub.sqlite")).unwrap().conn;
        let vault_id = crate::knowledge::vault(&conn, Path::new("/v")).unwrap();
        conn.execute_batch("BEGIN").unwrap();
        let sources: Vec<String> = (0..700).map(|i| format!("/v/s{i:04}.md")).collect();
        for (i, path) in sources.iter().enumerate() {
            let id = format!("n{i}");
            conn.execute(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?1,'h')",
                params![id, vault_id, path],
            )
            .unwrap();
            for (target, line) in [("Other", 1), ("Hub", i as i64 + 2)] {
                conn.execute(
                    "INSERT INTO knowledge_edges(source,source_block,target_ref,start_line) VALUES(?1,'b',?2,?3)",
                    params![id, target, line],
                )
                .unwrap();
            }
        }
        conn.execute_batch("COMMIT").unwrap();
        let keys: HashSet<String> = [link_target_key("Hub")].into();
        // Not while this connection has changes the others cannot see.
        conn.execute_batch("BEGIN").unwrap();
        assert!(lines_of_many_sources(&conn, &vault_id, &keys, &sources, true).is_none());
        conn.execute_batch("COMMIT").unwrap();
        assert!(lines_of_many_sources(&conn, &vault_id, &keys, &sources[..10], true).is_none());
        let shared = lines_of_many_sources(&conn, &vault_id, &keys, &sources, true)
            .expect("a file database and many sources")
            .unwrap();
        assert_eq!(shared, lines_of_sources(&conn, &vault_id, &keys, &sources).unwrap());
        assert_eq!(shared.len(), 700);
        assert_eq!(shared[699], ("/v/s0699.md".into(), "n699".into(), 701));
    }

    #[test]
    fn resolver_lookup_queries_use_index_seeks_not_table_scans() {
        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let explain = |sql: &str, p: &[&str]| -> String {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let bound: Vec<&dyn rusqlite::ToSql> =
                p.iter().map(|value| value as &dyn rusqlite::ToSql).collect();
            let details = stmt
                .query_map(bound.as_slice(), |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            details.join("\n")
        };
        let cases: [(&str, &str, &[&str], Option<&str>); 7] = [
            (
                "knowledge exact",
                KNOWLEDGE_EXACT_SQL,
                &["vault", "/vault/Note.md"],
                None,
            ),
            (
                "knowledge exact nocase",
                KNOWLEDGE_EXACT_NOCASE_SQL,
                &["vault", "/vault/Note.md"],
                Some("idx_knowledge_notes_path_nocase"),
            ),
            ("notes exact", NOTES_EXACT_SQL, &["/vault/Note.md"], None),
            (
                "notes exact nocase",
                NOTES_EXACT_NOCASE_SQL,
                &["/vault/Note.md"],
                Some("idx_notes_id_nocase"),
            ),
            (
                "notes title",
                NOTES_TITLE_SQL,
                &["Intro"],
                Some("idx_notes_title_nocase"),
            ),
            (
                "knowledge title",
                KNOWLEDGE_TITLE_SQL,
                &["vault", "Intro"],
                Some("idx_knowledge_notes_vault_title_nocase"),
            ),
            (
                "alias lookup",
                ALIAS_LOOKUP_SQL,
                &["Alias"],
                Some("idx_aliases_alias_nocase"),
            ),
        ];
        for (label, sql, p, required_index) in cases {
            let plan = explain(sql, p);
            let upper = plan.to_uppercase();
            assert!(
                upper.contains("SEARCH"),
                "{label} must use an index seek: {plan}"
            );
            assert!(
                !upper.contains("SCAN NOTES"),
                "{label} must not scan notes: {plan}"
            );
            assert!(
                !upper.contains("SCAN ALIASES"),
                "{label} must not scan aliases: {plan}"
            );
            if let Some(index) = required_index {
                assert!(
                    plan.contains(index),
                    "{label} should use {index}: {plan}"
                );
            }
        }
    }

    #[test]
    fn scale_50k_notes_snapshot_and_resolve_under_50ms() {
        use std::time::{Duration, Instant};

        let database = db::Database::open(":memory:").unwrap();
        let conn = &database.conn;
        let root = Path::new("/scale-vault");
        let vault_id = crate::knowledge::vault(conn, root).unwrap();
        let root_key = crate::vault_tree::vault_root_key(root);
        let folder_count = 200usize;
        let notes_per_folder = 250usize;
        let total_notes = folder_count * notes_per_folder;

        {
            let tx = conn.unchecked_transaction().unwrap();
            {
                let mut insert_note = tx
                    .prepare(
                        "INSERT INTO notes(id,title,path,updated_at,mtime_ns,size_bytes,parent_rel)
                         VALUES(?1,?2,?1,1,1,1,?3)",
                    )
                    .unwrap();
                let mut insert_kn = tx
                    .prepare(
                        "INSERT INTO knowledge_notes(id,vault_id,path,title,hash,deleted,parent_rel)
                         VALUES(?1,?2,?3,?4,'',0,?5)",
                    )
                    .unwrap();
                let mut insert_folder = tx
                    .prepare(
                        "INSERT INTO vault_folders(vault_root,rel_path,parent_rel,name,direct_folder_count,direct_note_count)
                         VALUES(?1,?2,'',?3,0,?4)",
                    )
                    .unwrap();
                let mut insert_alias = tx
                    .prepare("INSERT INTO aliases(alias,note_id) VALUES(?1,?2)")
                    .unwrap();
                for folder_idx in 0..folder_count {
                    let folder = if folder_idx == 0 {
                        "Sub".to_string()
                    } else {
                        format!("Folder{:03}", folder_idx)
                    };
                    insert_folder
                        .execute(params![&root_key, &folder, &folder, notes_per_folder as i64])
                        .unwrap();
                    for note_idx in 0..notes_per_folder {
                        let title = if note_idx == 0 {
                            "Intro".to_string()
                        } else {
                            format!("Note{note_idx}")
                        };
                        let id = format!("/scale-vault/{folder}/{title}.md");
                        insert_note
                            .execute(params![&id, &title, &folder])
                            .unwrap();
                        let knowledge_id = format!("k-{folder_idx}-{note_idx}");
                        insert_kn
                            .execute(params![
                                &knowledge_id,
                                &vault_id,
                                &id,
                                &title,
                                &folder
                            ])
                            .unwrap();
                        if note_idx == 1 && (folder == "Sub" || folder == "Folder001") {
                            insert_alias
                                .execute(params!["Shared Alias", &id])
                                .unwrap();
                        }
                        if note_idx == 2 && folder == "Sub" {
                            insert_alias
                                .execute(params!["Unique Alias 7", &id])
                                .unwrap();
                        }
                    }
                }
            }
            tx.commit().unwrap();
        }

        let router = PathRouter::default();
        // Other tests share the processor, so the best of five runs counts.
        // Each starts cold: the write drops the cached totals, and the
        // statements are prepared anew.
        let cold = || {
            conn.execute("UPDATE vault_folders SET name=name WHERE rowid=1", [])
                .unwrap();
            conn.flush_prepared_statement_cache();
            Instant::now()
        };
        let (root_elapsed, root_snapshot) = (0..5)
            .map(|_| {
                let start = cold();
                let snapshot = crate::vault_tree::snapshot_from_db(
                    conn,
                    root,
                    &root_key,
                    &router,
                    "",
                    0,
                    100,
                )
                .unwrap();
                (start.elapsed(), snapshot)
            })
            .min_by_key(|run| run.0)
            .unwrap();
        assert!(
            root_elapsed < Duration::from_millis(50),
            "root snapshot took {root_elapsed:?}"
        );
        assert_eq!(root_snapshot.total_notes, total_notes);
        assert_eq!(root_snapshot.total_folders, folder_count);
        assert!(root_snapshot.folders.len() == folder_count);
        assert!(root_snapshot.notes.is_empty());

        let (child_elapsed, child_snapshot) = (0..5)
            .map(|_| {
                let start = cold();
                let snapshot = crate::vault_tree::snapshot_from_db(
                    conn,
                    root,
                    &root_key,
                    &router,
                    "Sub",
                    0,
                    100,
                )
                .unwrap();
                (start.elapsed(), snapshot)
            })
            .min_by_key(|run| run.0)
            .unwrap();
        assert!(
            child_elapsed < Duration::from_millis(50),
            "child folder snapshot took {child_elapsed:?}"
        );
        assert_eq!(child_snapshot.notes.len(), 100);
        assert_eq!(child_snapshot.next_offset, Some(100));
        assert!(child_snapshot
            .notes
            .iter()
            .all(|note| note.relative_path.starts_with("Sub/")));

        let from_path = "/scale-vault/Sub/Note1.md";
        let targets: Vec<String> = vec![
            "[[Sub/Intro]]".into(),
            "Intro".into(),
            "Note1".into(),
            "Shared Alias".into(),
            "Unique Alias 7".into(),
            "Folder001/Intro".into(),
            "Folder199/Note249".into(),
            "Sub/Note149".into(),
            "Note249".into(),
            "Missing Note".into(),
            "Folder999/NoSuch".into(),
            "NoSuchNote".into(),
            "Folder050/Intro".into(),
            "Folder051/Note100".into(),
            "Folder100/Note200".into(),
            "Note200".into(),
            "Folder002/Note42".into(),
            "Folder003/NoSuch".into(),
            "Folder004/Intro".into(),
            "Unique Missing".into(),
        ];
        assert_eq!(targets.len(), 20);
        let (resolve_elapsed, resolved) = (0..5)
            .map(|_| {
                let start = cold();
                let resolved = resolve_note_refs_with_conn(
                    conn,
                    &vault_id,
                    root,
                    Some(from_path),
                    &targets,
                    Some(&router),
                )
                .unwrap();
                (start.elapsed(), resolved)
            })
            .min_by_key(|run| run.0)
            .unwrap();
        assert!(
            resolve_elapsed < Duration::from_millis(50),
            "resolving 20 targets took {resolve_elapsed:?}"
        );
        assert_eq!(resolved.len(), 20);
        assert!(resolved[0].exists);
        assert_eq!(resolved[0].query, "[[Sub/Intro]]");
        assert_eq!(resolved[0].relative_path, "Sub/Intro.md");
        assert_eq!(resolved[1].relative_path, "Sub/Intro.md");
        assert_eq!(resolved[2].relative_path, "Sub/Note1.md");
        assert_eq!(resolved[3].relative_path, "Sub/Note1.md");
        assert_eq!(resolved[4].relative_path, "Sub/Note2.md");
        assert_eq!(resolved[5].relative_path, "Folder001/Intro.md");
        assert_eq!(resolved[6].relative_path, "Folder199/Note249.md");
        assert_eq!(resolved[8].relative_path, "Sub/Note249.md");
        assert!(!resolved[9].exists);
        assert_eq!(resolved[9].path, "Missing Note");
        assert!(!resolved[10].exists);
        assert_eq!(resolved[10].path, "Folder999/NoSuch");
        assert!(!resolved[11].exists);
        assert_eq!(resolved[12].relative_path, "Folder050/Intro.md");
        assert_eq!(resolved[13].relative_path, "Folder051/Note100.md");
        assert_eq!(resolved[14].relative_path, "Folder100/Note200.md");
        assert_eq!(resolved[15].relative_path, "Sub/Note200.md");
        assert_eq!(resolved[16].relative_path, "Folder002/Note42.md");
        assert!(!resolved[17].exists);
        assert_eq!(resolved[18].relative_path, "Folder004/Intro.md");
        assert!(!resolved[19].exists);
    }

    #[test]
    fn graph_and_sql_resolver_disambiguate_duplicates_aliases_and_ghosts() {
        let (_dir, conn, vault_id, root) = fixture();
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderA/Intro.md",
            "# Intro\n\n[[FolderB/Intro]]",
            &[],
        );
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderB/Intro.md",
            "# Intro\n\n[[FolderA/Intro]] [[Intro]]",
            &[],
        );
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderA/Cell.md",
            "# Cell\n\nBody",
            &["Plasma Membrane".into()],
        );
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderA/Source.md",
            "# Source\n\n[[Intro]] [[FolderB/Intro]] [[Plasma Membrane]] [[Missing Note]]",
            &[],
        );
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderB/Other.md",
            "# Other\n\n[[FolderB/Intro]] [[Plasma Membrane]]",
            &[],
        );

        let graph = db::get_graph_for_vault(&conn, &vault_id, Some(&root), None).unwrap();
        let ids: Vec<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids.contains(&"FolderA/Intro.md"), "{ids:?}");
        assert!(ids.contains(&"FolderB/Intro.md"), "{ids:?}");
        assert!(ids.contains(&"FolderA/Source.md"), "{ids:?}");
        assert!(ids.contains(&"Missing Note"), "{ids:?}");
        // No fake ghost for a path-qualified target that resolved to a real note.
        assert!(
            !graph
                .nodes
                .iter()
                .any(|n| !n.exists && n.id.eq_ignore_ascii_case("FolderB/Intro")),
            "{:?}",
            graph.nodes
        );
        let ghost = graph
            .nodes
            .iter()
            .find(|n| n.id == "Missing Note")
            .expect("ghost node");
        assert!(!ghost.exists);
        assert_eq!(ghost.links_count, Some(1));

        let has_edge = |a: &str, b: &str| {
            graph.links.iter().any(|l| {
                (l.source == a && l.target == b) || (l.source == b && l.target == a)
            })
        };
        // Same-folder sibling title resolves to FolderA/Intro.md.
        assert!(has_edge("FolderA/Source.md", "FolderA/Intro.md"), "{:?}", graph.links);
        // Path-qualified [[FolderB/Intro]] resolves to FolderB/Intro.md.
        assert!(has_edge("FolderA/Source.md", "FolderB/Intro.md"));
        // YAML alias resolves.
        assert!(has_edge("FolderA/Source.md", "FolderA/Cell.md"));
        // Ghost edge.
        assert!(has_edge("FolderA/Source.md", "Missing Note"));
        // Reciprocal A<->B links deduplicate to a single undirected edge.
        let reciprocal = graph
            .links
            .iter()
            .filter(|l| {
                (l.source == "FolderA/Intro.md" && l.target == "FolderB/Intro.md")
                    || (l.source == "FolderB/Intro.md" && l.target == "FolderA/Intro.md")
            })
            .count();
        assert_eq!(reciprocal, 1);
        // Self-link [[Intro]] inside FolderB/Intro.md does not create a self loop.
        assert!(graph.links.iter().all(|l| l.source != l.target));
        let source_node = graph
            .nodes
            .iter()
            .find(|n| n.id == "FolderA/Source.md")
            .unwrap();
        assert_eq!(source_node.links_count, Some(4));
        assert!(graph.version > 0);
        let version_before = graph.version;
        add_note(
            &conn,
            &vault_id,
            &root,
            "FolderC/Extra.md",
            "# Extra",
            &[],
        );
        let graph_after =
            db::get_graph_for_vault(&conn, &vault_id, Some(&root), None).unwrap();
        assert!(graph_after.version > version_before);

        let from_path = crate::path_util::path_id(&root.join("FolderA/Source.md"));
        let targets = vec![
            "FolderB/Intro".to_string(),
            "Intro".to_string(),
            "Plasma Membrane".to_string(),
            "Missing Note".to_string(),
        ];
        let resolved =
            resolve_note_refs_with_conn(&conn, &vault_id, &root, Some(&from_path), &targets, None)
                .unwrap();
        assert_eq!(resolved.len(), 4);
        assert!(resolved[0].exists);
        assert_eq!(resolved[0].relative_path, "FolderB/Intro.md");
        assert!(resolved[1].exists);
        assert_eq!(resolved[1].relative_path, "FolderA/Intro.md");
        assert!(resolved[2].exists);
        assert_eq!(resolved[2].relative_path, "FolderA/Cell.md");
        assert!(!resolved[3].exists);
        assert_eq!(resolved[3].relative_path, "Missing Note");
        assert_eq!(resolved[3].title, "Missing Note");

        // From FolderB/Other.md, bare [[Intro]] prefers the same folder.
        let from_b = crate::path_util::path_id(&root.join("FolderB/Other.md"));
        let resolved_b = resolve_note_refs_with_conn(
            &conn,
            &vault_id,
            &root,
            Some(&from_b),
            &["Intro".to_string()],
            None,
        )
        .unwrap();
        assert_eq!(resolved_b[0].relative_path, "FolderB/Intro.md");
    }
}

#[cfg(test)]
mod edge_cache_tests {
    use super::*;
    use crate::db;

    struct Vault {
        _dir: tempfile::TempDir,
        conn: Connection,
        id: String,
        root: PathBuf,
    }

    impl Vault {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let conn = db::Database::open(":memory:").unwrap().conn;
            let id = crate::knowledge::vault(&conn, &root).unwrap();
            Self {
                _dir: dir,
                conn,
                id,
                root,
            }
        }

        fn path(&self, rel: &str) -> String {
            crate::path_util::path_id(
                &self
                    .root
                    .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
            )
        }

        fn write(&self, rel: &str, content: &str) -> String {
            let path = self.path(rel);
            std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            let title = Path::new(&path)
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_string();
            db::upsert_note_with_stat(&self.conn, &path, &title, &path, &[], None, None, Some(""))
                .unwrap();
            crate::knowledge::sync(&self.conn, &self.id, &path, content).unwrap();
            path
        }

        fn build(&self) {
            mark_edge_targets_ready(&self.conn, &self.id);
            rebuild_resolved_edges(&self.conn, &self.id, &self.root, None, 2).unwrap();
        }

        fn targets(&self, rel: &str) -> Vec<String> {
            assert!(resolved_edges_current(&self.conn, &self.id));
            query_strings(&self.conn, TARGETS_OF_SOURCE_SQL, &[&self.path(rel)]).unwrap()
        }

        fn degree(&self, node: &str) -> i64 {
            self.conn
                .query_row(
                    "SELECT degree FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2",
                    params![self.id, node],
                    |r| r.get(0),
                )
                .unwrap_or(0)
        }

        fn backlinks(&self, rel: &str) -> Vec<(String, i64)> {
            let path = self.path(rel);
            let title = Path::new(&path)
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_string();
            incoming_explicit_edges(
                &self.conn, &self.id, &self.root, &path, &title, &[], None,
            )
            .unwrap()
            .into_iter()
            .map(|(source, _, line)| (source, line))
            .collect()
        }
    }

    #[test]
    fn link_target_key_is_the_lowercase_stem_of_the_last_segment() {
        for raw in ["Note", "a/b/Note.md", "a\\b\\ NOTE.MD ", "x/note"] {
            assert_eq!(link_target_key(raw), "note", "{raw}");
        }
        assert_eq!(link_target_key("v1.2"), "v1.2");
        assert_eq!(link_target_key("Éa"), "Éa".to_ascii_lowercase());
    }

    #[test]
    fn edges_follow_notes_that_are_created_renamed_and_deleted() {
        let v = Vault::new();
        v.write("Source.md", "[[Later]] and [[a_%/Deep.md|label]]\n\n[[Later#Head]]");
        v.write("a_%/Deep.md", "body");
        assert!(!resolved_edges_current(&v.conn, &v.id));
        v.build();
        let deep = v.path("a_%/Deep.md");
        assert_eq!(v.targets("Source.md"), {
            let mut expected = vec![deep.clone(), "Later".to_string()];
            expected.sort();
            expected
        });
        assert_eq!(v.degree(&deep), 1);
        assert_eq!(v.degree("Later"), 1);

        // Creating the missing note re-points the link to it.
        let later = v.write("b/Later.md", "new");
        assert!(v.targets("Source.md").contains(&later));
        assert_eq!(v.degree("Later"), 0);
        assert_eq!(v.degree(&later), 1);
        assert_eq!(v.backlinks("b/Later.md"), vec![(v.path("Source.md"), 1)]);

        // Renaming it turns the link back into a missing target.
        let renamed = v.path("b/Renamed.md");
        v.conn
            .execute("DELETE FROM notes WHERE path=?1", [&later])
            .unwrap();
        std::fs::rename(&later, &renamed).unwrap();
        crate::knowledge::move_path(&v.conn, &later, &renamed).unwrap();
        v.conn
            .execute(
                "UPDATE knowledge_notes SET title='Renamed' WHERE path=?1",
                [&renamed],
            )
            .unwrap();
        assert!(v.targets("Source.md").contains(&"Later".to_string()));
        assert_eq!(v.degree(&renamed), 0);

        // Deleting a target, including the indexer's own row cleanup.
        v.conn
            .execute("DELETE FROM notes WHERE path=?1", [&deep])
            .unwrap();
        v.conn
            .execute(
                "DELETE FROM resolved_graph_edges WHERE source=?1 OR target=?1",
                [&deep],
            )
            .unwrap();
        crate::knowledge::remove(&v.conn, &deep).unwrap();
        assert!(v.targets("Source.md").contains(&"a_%/Deep.md".to_string()));
        assert_eq!(v.degree(&deep), 0);
    }

    #[test]
    fn a_dropped_link_lowers_the_degree_even_after_the_indexer_cleared_rows() {
        let v = Vault::new();
        let source = v.write("Source.md", "[[Other]]");
        let other = v.write("Other.md", "x");
        v.build();
        assert_eq!(v.degree(&other), 1);
        v.conn
            .execute("DELETE FROM resolved_graph_edges WHERE source=?1", [&source])
            .unwrap();
        v.write("Source.md", "nothing");
        assert!(v.targets("Source.md").is_empty());
        assert_eq!(v.degree(&other), 0);
    }

    #[test]
    fn equal_titles_stay_inside_their_vault_and_folder() {
        let v = Vault::new();
        v.write("a/Same.md", "x");
        v.write("b/Same.md", "x2");
        v.write("a/From.md", "[[Same]] [[Ghost]]");
        let other_dir = tempfile::tempdir().unwrap();
        let other_root = std::fs::canonicalize(other_dir.path()).unwrap();
        let other = Vault {
            id: crate::knowledge::vault(&v.conn, &other_root).unwrap(),
            conn: Connection::open_in_memory().unwrap(),
            root: other_root,
            _dir: other_dir,
        };
        for (rel, body) in [("Same.md", "y"), ("From.md", "[[Same]] [[Ghost]]")] {
            let path = other.path(rel);
            std::fs::write(&path, body).unwrap();
            let title = rel.trim_end_matches(".md");
            db::upsert_note_with_stat(&v.conn, &path, title, &path, &[], None, None, Some(""))
                .unwrap();
            crate::knowledge::sync(&v.conn, &other.id, &path, body).unwrap();
        }
        mark_edge_targets_ready(&v.conn, &other.id);
        v.build();
        rebuild_resolved_edges(&v.conn, &other.id, &other.root, None, 10).unwrap();
        assert_eq!(v.backlinks("a/Same.md"), vec![(v.path("a/From.md"), 1)]);
        assert!(v.backlinks("b/Same.md").is_empty());
        // The same missing target is counted once per vault.
        assert_eq!(v.degree("Ghost"), 1);
    }

    #[test]
    fn fallback_backlinks_match_before_and_after_the_cache_is_built() {
        let v = Vault::new();
        v.write("sub/Target.md", "x");
        v.write("One.md", "intro\n\n[[sub/Target]]");
        v.write("Two.md", "[[Target.md|t]]");
        v.write("Three.md", "[[Other/Target]]");
        // A wrong folder still resolves by file name, as opening the link does.
        let expected = vec![
            (v.path("One.md"), 3),
            (v.path("Three.md"), 1),
            (v.path("Two.md"), 1),
        ];
        // Keys not built yet.
        assert_eq!(v.backlinks("sub/Target.md"), expected);
        mark_edge_targets_ready(&v.conn, &v.id);
        assert_eq!(v.backlinks("sub/Target.md"), expected);
        v.build();
        assert!(resolved_edges_current(&v.conn, &v.id));
        assert_eq!(v.backlinks("sub/Target.md"), expected);
    }

    #[test]
    fn stale_derived_data_is_rebuilt_in_batches() {
        let v = Vault::new();
        v.write("A.md", "[[B]]");
        v.write("B.md", "x");
        v.write("C.md", "x3");
        v.build();
        // An older build advances the revision without stamping it.
        v.conn
            .execute("UPDATE knowledge_vaults SET revision=revision+1", [])
            .unwrap();
        assert!(!resolved_edges_current(&v.conn, &v.id));
        assert_eq!(
            rebuild_resolved_edges_step(&v.conn, &v.id, &v.root, None, 2, &mut None).unwrap(),
            (0, true)
        );
        v.conn
            .execute("DELETE FROM resolved_graph_edges", [])
            .unwrap();
        mark_edge_targets_ready(&v.conn, &v.id);
        assert!(!resolved_edges_current(&v.conn, &v.id));
        let step = rebuild_resolved_edges_step(&v.conn, &v.id, &v.root, None, 2, &mut None).unwrap();
        assert_eq!(step, (2, false));
        assert!(!resolved_edges_current(&v.conn, &v.id));
        rebuild_resolved_edges(&v.conn, &v.id, &v.root, None, 2).unwrap();
        assert_eq!(v.targets("A.md"), vec![v.path("B.md")]);
    }

    /// One note's edges replaced whole, which the bulk build is compared with.
    fn refresh_source(
        conn: &Connection,
        vault_id: &str,
        root: &Path,
        router: Option<&PathRouter>,
        note_id: &str,
        source_path: &str,
        deleted: bool,
    ) -> Result<(), String> {
        let range = vault_path_range(root);
        let mut touched: HashSet<String> =
            query_strings(conn, TARGETS_OF_SOURCE_SQL, &[&source_path])?
                .into_iter()
                .collect();
        // The indexer drops a note's rows before this replay runs, so the previous
        // targets are remembered here to recount their degrees.
        let remembered: Option<String> = conn
            .query_row(
                "SELECT targets FROM resolved_edge_notes WHERE note_id=?1",
                [note_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(remembered) = remembered {
            touched.extend(serde_json::from_str::<Vec<String>>(&remembered).unwrap_or_default());
        }
        let targets = if deleted {
            Vec::new()
        } else {
            resolve_outgoing(conn, vault_id, root, router, note_id, source_path, None, None)?
        };
        conn.execute(
            "DELETE FROM resolved_graph_edges WHERE source=?1",
            [source_path],
        )
        .map_err(|e| e.to_string())?;
        {
            let mut insert = conn
                .prepare_cached("INSERT OR IGNORE INTO resolved_graph_edges(source,target) VALUES(?1,?2)")
                .map_err(|e| e.to_string())?;
            for target in &targets {
                insert
                    .execute(params![source_path, target])
                    .map_err(|e| e.to_string())?;
            }
        }
        let json = serde_json::to_string(&targets).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE resolved_edge_notes SET targets=?2 WHERE note_id=?1",
            params![note_id, json],
        )
        .map_err(|e| e.to_string())?;
        touched.extend(targets);
        touched.insert(source_path.to_string());
        for node in touched {
            update_graph_node_degree(conn, vault_id, &range, &node)?;
        }
        Ok(())
    }

    /// The full build as one refresh per note, the way the catch-up does it.
    fn build_note_by_note(v: &Vault) {
        v.conn
            .execute(
                "DELETE FROM resolved_graph_edges WHERE source>=?1 AND source<?2",
                params![vault_path_range(&v.root).0, vault_path_range(&v.root).1],
            )
            .unwrap();
        for table in ["graph_node_degree", "resolved_edge_notes"] {
            v.conn
                .execute(&format!("DELETE FROM {table} WHERE vault_id=?1"), [&v.id])
                .unwrap();
        }
        let notes: Vec<(String, String, String)> = v
            .conn
            .prepare("SELECT id,path,title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 ORDER BY path")
            .unwrap()
            .query_map([&v.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let range = vault_path_range(&v.root);
        for (id, path, title) in notes {
            record_note_identity(&v.conn, &v.id, &range, &id, &path, &title, false).unwrap();
            refresh_source(&v.conn, &v.id, &v.root, None, &id, &path, false).unwrap();
        }
    }

    /// Edges, degrees and the per-note rows of one vault.
    fn edge_cache(v: &Vault) -> Vec<String> {
        let mut out: Vec<String> = resolved_edges_for_vault(&v.conn, &v.root)
            .unwrap()
            .into_iter()
            .map(|(source, target)| format!("edge {source} -> {target}"))
            .collect();
        for sql in [
            "SELECT 'degree '||note_id||' '||degree FROM graph_node_degree WHERE vault_id=?1 ORDER BY 1",
            "SELECT 'note '||note_id||' '||path||' '||sig||' '||targets FROM resolved_edge_notes WHERE vault_id=?1 ORDER BY 1",
        ] {
            out.extend(query_strings(&v.conn, sql, &[&v.id]).unwrap());
        }
        out
    }

    #[test]
    fn the_bulk_build_equals_one_refresh_per_note() {
        let v = Vault::new();
        v.write("a/Same.md", "[[Same]] [[b_1/Same]] [[nowhere]] [[../Top]]");
        v.write("b_1/Same.md", "[[./Same]] [[100%/Deep/Leaf]] [[nickname]]");
        v.write("100%/Deep/Leaf.md", "[[Deep/Leaf]] [[Top.md]] [[SAME]]");
        v.write("100%/Other.md", "[[Leaf|shown]] [[Leaf#part]] [[missing/dir/Note]]");
        v.write("bX1/Same.md", "[[Same]]");
        v.write("Top.md", "[[a/Same]] [[Nowhere]] [[量子]]");
        v.write("量子.md", "[[Top]] [[q.pdf]]");
        v.write("Empty.md", "");
        // More link targets than one page of the degree count.
        let many: String = (0..700).map(|i| format!("[[ghost {i}]] ")).collect();
        v.write("Many.md", &many);
        let aliased = v.path("Empty.md");
        v.conn
            .execute("INSERT INTO aliases(alias,note_id) VALUES('nickname',?1)", [&aliased])
            .unwrap();
        v.conn
            .execute("INSERT INTO links(source,target) VALUES(?1,'Top')", [&aliased])
            .unwrap();
        // A second vault in the same database with the same names.
        let other = tempfile::tempdir().unwrap();
        let other_root = std::fs::canonicalize(other.path()).unwrap();
        let other_id = crate::knowledge::vault(&v.conn, &other_root).unwrap();
        for (name, content) in [("Same.md", "[[Top]]"), ("Top.md", "[[Same]] [[nickname]]")] {
            let path = crate::path_util::path_id(&other_root.join(name));
            std::fs::write(&path, content).unwrap();
            let title = name.trim_end_matches(".md");
            db::upsert_note_with_stat(&v.conn, &path, title, &path, &[], None, None, Some(""))
                .unwrap();
            crate::knowledge::sync(&v.conn, &other_id, &path, content).unwrap();
        }
        mark_edge_targets_ready(&v.conn, &v.id);
        ensure_edge_schema(&v.conn).unwrap();
        build_note_by_note(&v);
        let expected = edge_cache(&v);
        assert!(expected.len() > 700, "{expected:?}");
        for batch in [2, 500] {
            set_maintenance_state(&v.conn, &v.id, "stale", "").unwrap();
            assert!(rebuild_resolved_edges(&v.conn, &v.id, &v.root, None, batch).unwrap() >= 9);
            assert_eq!(edge_cache(&v), expected, "batch {batch}");
            assert!(resolved_edges_current(&v.conn, &v.id));
        }
        // Every step resumes from the stored cursor alone, as after a restart.
        set_maintenance_state(&v.conn, &v.id, "stale", "").unwrap();
        let mut steps = 0;
        while !rebuild_resolved_edges_step(&v.conn, &v.id, &v.root, None, 2, &mut None)
            .unwrap()
            .1
        {
            steps += 1;
            assert!(steps < 100);
        }
        assert_eq!(edge_cache(&v), expected);
    }

    #[test]
    fn a_build_that_starts_over_loads_the_keys_again() {
        let v = Vault::new();
        v.write("A.md", "[[Later]]");
        v.write("B.md", "[[A]]");
        v.write("C.md", "x");
        mark_edge_targets_ready(&v.conn, &v.id);
        let mut build = None;
        let step = |build: &mut Option<EdgeBuild>| {
            rebuild_resolved_edges_step(&v.conn, &v.id, &v.root, None, 2, build).unwrap()
        };
        assert_eq!(step(&mut build), (2, false));
        // Added before the next build starts, so no catch-up replays it.
        let later = v.write("Later.md", "y");
        v.conn
            .execute(
                "UPDATE knowledge_notes SET updated_at=unixepoch()-100 WHERE path=?1",
                [&later],
            )
            .unwrap();
        set_maintenance_state(&v.conn, &v.id, "stale", "").unwrap();
        while !step(&mut build).1 {}
        assert_eq!(v.targets("A.md"), vec![later]);
        let built = edge_cache(&v);
        build_note_by_note(&v);
        assert_eq!(built, edge_cache(&v));
    }

    #[test]
    fn find_notes_by_title_lists_titles_and_aliases_ordered_by_path() {
        let v = Vault::new();
        v.write("z/Osmosis.md", "a");
        v.write("a/osmosis.md", "b");
        let other = v.write("m/Water.md", "c");
        v.conn
            .execute(
                "INSERT INTO aliases(alias,note_id) VALUES('OSMOSIS',?1)",
                [&other],
            )
            .unwrap();
        let found = notes_by_title(&v.conn, &v.id, &v.root, "Osmosis", 50).unwrap();
        let paths: Vec<&str> = found.iter().map(|m| m.relative_path.as_str()).collect();
        assert_eq!(paths, ["a/osmosis.md", "m/Water.md", "z/Osmosis.md"]);
        assert_eq!(notes_by_title(&v.conn, &v.id, &v.root, "Osmosis", 1).unwrap().len(), 1);
        assert!(notes_by_title(&v.conn, "elsewhere", &v.root, "Osmosis", 9)
            .unwrap()
            .is_empty());
        assert!(notes_by_title(&v.conn, &v.id, &v.root, "  ", 9).unwrap().is_empty());
    }

    #[test]
    fn a_reader_never_waits_for_the_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db_file = root.join("index.db").to_string_lossy().to_string();
        let conn = db::Database::open(&db_file).unwrap().conn;
        let id = crate::knowledge::vault(&conn, &root).unwrap();
        let v = Vault {
            _dir: dir,
            conn,
            id,
            root,
        };
        v.write("Source.md", "[[Target]]");
        v.write("Target.md", "x");
        v.build();
        v.write("Second.md", "[[Target]]");
        // A new connection gets 120 s while an index build is running in this
        // process (any test may hold one), so pin a distinctive timeout here.
        v.conn.busy_timeout(std::time::Duration::from_millis(4321)).unwrap();
        let expected = vec![(v.path("Second.md"), 1), (v.path("Source.md"), 1)];
        let writer = db::Database::open(&db_file).unwrap().conn;
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        for stale in [false, true] {
            if stale {
                writer
                    .execute("UPDATE knowledge_vaults SET revision=revision+1", [])
                    .unwrap();
                writer.execute_batch("COMMIT; BEGIN IMMEDIATE").unwrap();
            }
            let started = std::time::Instant::now();
            assert!(!resolved_edges_current(&v.conn, &v.id));
            assert_eq!(v.backlinks("Target.md"), expected);
            assert!(started.elapsed().as_millis() < 200, "{:?}", started.elapsed());
        }
        let timeout: i64 = v
            .conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 4321);
    }

    #[test]
    fn an_abandoned_inline_refresh_leaves_nothing_behind_in_an_outer_transaction() {
        let v = Vault::new();
        v.write("One.md", "[[Later]]");
        v.write("Two.md", "[[Later]]");
        // Older than the watermark, so only the new note leads back to them.
        v.conn
            .execute("UPDATE knowledge_notes SET updated_at=updated_at-100", [])
            .unwrap();
        v.build();
        let later = v.write("Later.md", "new");
        let (_, cursor) = maintenance_row(&v.conn, &v.id).unwrap();
        v.conn.execute_batch("BEGIN").unwrap();
        assert!(catch_up_step(&v.conn, &v.id, &v.root, None, &cursor, 100, Some(1)).is_err());
        v.conn.execute_batch("COMMIT").unwrap();
        rebuild_resolved_edges(&v.conn, &v.id, &v.root, None, 100).unwrap();
        assert_eq!(v.targets("One.md"), vec![later.clone()]);
        assert_eq!(v.targets("Two.md"), vec![later]);
    }

    #[test]
    fn links_written_by_an_older_build_are_picked_up() {
        let v = Vault::new();
        let a = v.write("A.md", "no links yet");
        let b = v.write("B.md", "x");
        // Older than the watermark: only the reset can bring them back.
        v.conn
            .execute("UPDATE knowledge_notes SET updated_at=updated_at-100", [])
            .unwrap();
        finish_maintenance(&v.conn, &v.id, &v.root);
        v.conn
            .execute(
                "INSERT INTO knowledge_edges(source,source_block,target_ref,target_anchor,start_line)
                 SELECT id,'old-block','B',NULL,1 FROM knowledge_notes WHERE path=?1",
                [&a],
            )
            .unwrap();
        v.conn
            .execute("UPDATE knowledge_vaults SET revision=revision+1", [])
            .unwrap();
        let (edges, degrees) = {
            finish_maintenance(&v.conn, &v.id, &v.root);
            checked_edge_cache(&v.conn, &v.id, &v.root)
        };
        assert_eq!(edges, vec![(a.clone(), b.clone())]);
        assert_eq!(degrees.len(), 2);
        assert_eq!(v.backlinks("B.md"), vec![(a, 1)]);
    }

    #[test]
    fn a_watermark_ahead_of_the_clock_rebuilds_once() {
        let v = Vault::new();
        v.write("Source.md", "[[Target]]");
        v.write("Target.md", "x");
        v.build();
        let future = unix_now() + 10_000;
        set_maintenance_state(&v.conn, &v.id, "done", &format!("1|{future}|")).unwrap();
        assert!(!resolved_edges_current(&v.conn, &v.id));
        assert_eq!(maintenance_row(&v.conn, &v.id).unwrap().0, "stale");
        rebuild_resolved_edges(&v.conn, &v.id, &v.root, None, 10).unwrap();
        assert!(resolved_edges_current(&v.conn, &v.id));
        v.write("Source.md", "no link");
        assert!(v.targets("Source.md").is_empty());
        // The background pass notices it too.
        set_maintenance_state(&v.conn, &v.id, "done", &format!("1|{future}|")).unwrap();
        rebuild_resolved_edges(&v.conn, &v.id, &v.root, None, 10).unwrap();
        let (_, cursor) = maintenance_row(&v.conn, &v.id).unwrap();
        assert!(!cursor.contains(&future.to_string()), "{cursor}");
    }

    /// A bulk copy gives many notes one time stamp; a later page must not step
    /// over the pages before it.
    #[test]
    fn a_late_page_of_changed_notes_skips_the_earlier_ones() {
        let v = Vault::new();
        v.write("A.md", "x");
        v.build();
        let vault: String = v
            .conn
            .query_row("SELECT vault_id FROM knowledge_notes LIMIT 1", [], |r| r.get(0))
            .unwrap();
        v.conn
            .execute_batch(&format!(
                "WITH RECURSIVE c(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM c WHERE i<3000)
                 INSERT INTO knowledge_notes(id,vault_id,path,title,updated_at,hash)
                 SELECT printf('n%05d',i),'{vault}',printf('p%05d',i),'t',9000000000000007,'' FROM c;
                 INSERT INTO knowledge_notes(id,vault_id,path,title,updated_at,hash)
                 VALUES('a','{vault}','later','t',9000000000000008,'');"
            ))
            .unwrap();
        let mut stmt = v.conn.prepare(CHANGED_NOTES_SQL).unwrap();
        let ids: Vec<String> = stmt
            .query_map(params![vault, 9_000_000_000_000_007_i64, "n02998", 10], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ids, ["n02999", "n03000", "a"]);
        let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
        assert!(steps < 500, "{steps} steps for three notes");
    }

    #[test]
    fn edge_cache_queries_never_scan_large_tables() {
        let v = Vault::new();
        v.write("A.md", "x");
        v.build();
        for sql in [
            CHANGED_NOTES_SQL,
            REFERRERS_BY_KEY_SQL,
            SOURCES_OF_TARGET_SQL,
            TARGETS_OF_SOURCE_SQL,
            NOTES_BY_TITLE_SQL,
        ] {
            let mut stmt = v.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let count = stmt.parameter_count();
            let params: Vec<String> = (0..count).map(|_| "1".to_string()).collect();
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(params), |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let plan = plan.join("\n");
            for table in ["knowledge_notes", "n", "t", "a", "resolved_graph_edges", "aliases"] {
                assert!(
                    !plan.lines().any(|line| line == format!("SCAN {table}")),
                    "{sql}: {plan}"
                );
            }
        }
    }
}

#[cfg(test)]
mod index_name_tests {
    use super::*;

    /// Each creator's index, by name and columns.
    const CHANGED: (&str, &str) = ("idx_knowledge_notes_vault_changed", "vault_id, updated_at, id");
    const LIVE: (&str, &str) = (
        "idx_knowledge_notes_vault_live_updated",
        "vault_id, deleted, updated_at, id",
    );
    const OLD: &str = "idx_knowledge_notes_vault_updated";

    fn columns(conn: &Connection, name: &str) -> Option<String> {
        conn.query_row(
            "SELECT group_concat(name, ', ') FROM (SELECT name FROM pragma_index_info(?1) ORDER BY seqno)",
            [name],
            |r| r.get(0),
        )
        .ok()
        .flatten()
    }

    fn index_named(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// A database as it may already be: the old name in one of its two shapes, or none.
    fn database_with_old(old: Option<&str>) -> Connection {
        let conn = crate::db::Database::open(":memory:").unwrap().conn;
        if let Some(columns) = old {
            conn.execute_batch(&format!(
                "CREATE INDEX {OLD} ON knowledge_notes({columns})"
            ))
            .unwrap();
        }
        conn
    }

    /// Runs both creators in the given order.
    fn create_both(conn: &Connection, resolver_first: bool) {
        crate::engine::vectors::ensure_columns(conn).unwrap();
        if resolver_first {
            ensure_edge_schema(conn).unwrap();
            crate::engine::vectors::create_indexes(conn).unwrap();
        } else {
            crate::engine::vectors::create_indexes(conn).unwrap();
            ensure_edge_schema(conn).unwrap();
        }
    }

    const OLD_SHAPES: [Option<&str>; 3] = [
        None,
        Some("vault_id, updated_at, id"),
        Some("vault_id, deleted, updated_at, id"),
    ];

    /// Plan lines of `sql` with `count` parameters bound to `1`.
    fn plan(conn: &Connection, sql: &str) -> String {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let count = stmt.parameter_count();
        let values: Vec<String> = (0..count).map(|_| "1".to_string()).collect();
        let lines: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(values), |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        lines.join("\n")
    }

    #[test]
    fn each_creator_gets_its_own_index_name_in_any_order() {
        for old in OLD_SHAPES {
            for resolver_first in [true, false] {
                let conn = database_with_old(old);
                create_both(&conn, resolver_first);
                let label = format!("old {old:?} resolver first {resolver_first}");
                assert_eq!(columns(&conn, CHANGED.0).as_deref(), Some(CHANGED.1), "{label}");
                assert_eq!(columns(&conn, LIVE.0).as_deref(), Some(LIVE.1), "{label}");
                assert!(!index_named(&conn, OLD), "old name still present: {label}");
            }
        }
    }

    #[test]
    fn changed_notes_and_backfill_pages_search_their_own_index() {
        for old in OLD_SHAPES {
            for resolver_first in [true, false] {
                let conn = database_with_old(old);
                create_both(&conn, resolver_first);
                let label = format!("old {old:?} resolver first {resolver_first}");
                let changed = plan(&conn, CHANGED_NOTES_SQL);
                assert!(
                    changed.contains(&format!("SEARCH knowledge_notes USING INDEX {}", CHANGED.0))
                        && changed.contains("updated_at>?"),
                    "{label}: {changed}"
                );
                let page = plan(&conn, &crate::engine::backfill::page_sql());
                assert!(
                    page.contains(&format!("USING INDEX {}", LIVE.0)),
                    "{label}: {page}"
                );
            }
        }
    }
}

#[cfg(test)]
mod shared_title_tests {
    use super::*;

    #[test]
    fn a_shared_title_picks_what_comparing_every_note_picks() {
        let folders = ["", "A", "a", "B", "A/x", "A/y", "a/X/deep", "B/x", "B/x/A", "C/c/c/c"];
        let mut seed = 7u64;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        for _ in 0..2000 {
            let entries: Vec<NoteEntry> = (0..1 + next(6))
                .map(|_| {
                    let folder = folders[next(folders.len())];
                    let name = ["Same.md", "same.md", "Same.markdown"][next(3)];
                    let rel = format!("{folder}/{name}").trim_start_matches('/').to_string();
                    NoteEntry {
                        id: rel.clone(),
                        stored_abs_path: rel.clone(),
                        abs_path: rel.clone(),
                        rel_path: rel,
                        title: "Same".into(),
                        aliases: Vec::new(),
                    }
                })
                .collect();
            let shared = SharedTitle::new(entries.clone());
            for from in folders.iter().chain(["A/z", "D", "B/x/A/more"].iter()) {
                assert_eq!(
                    shared.pick(from).map(|e| e.rel_path),
                    pick_candidates(entries.clone(), from).map(|e| e.rel_path),
                    "from {from:?} among {:?}",
                    entries.iter().map(|e| &e.rel_path).collect::<Vec<_>>()
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "resolver_hub_tests.rs"]
mod hub_tests;

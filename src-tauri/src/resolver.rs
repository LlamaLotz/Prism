//! Canonical wikilink/note-reference resolution and accurate graph assembly.
//!
//! Resolution priority (shared by `get_graph` and `resolve_note_refs`):
//! 1. exact vault-relative path with or without `.md`
//! 2. exact path resolved relative to the source note's folder (`..` aware)
//! 3. vault-relative suffix path when the target contains `/`
//! 4. title match (same folder / nearest common-ancestor folder tie-breaker)
//! 5. YAML alias match (same tie-breaker)
//! 6. uncreated ghost target

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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
        if router_idle && resolved_edges_ready(conn, vault_id) {
            if let Some(graph) = build_graph_from_resolved_edges(conn, vault_id, root)? {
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

/// Fast graph projection from the resolved edge cache. Returns `None` on
/// minimal legacy databases without `knowledge_notes` rows.
fn build_graph_from_resolved_edges(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<Option<GraphPayload>, String> {
    if !crate::knowledge::table_exists(conn, "knowledge_notes") {
        return Ok(None);
    }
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
        version: crate::db::current_graph_version(Some(conn)),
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

fn lookup_exact(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    root_key: &str,
    rel: &str,
    router: Option<&PathRouter>,
    knowledge_available: bool,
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
        if knowledge_available {
            let exact: Option<(String, String)> = conn
                .query_row(KNOWLEDGE_EXACT_SQL, params![vault_id, &abs], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()
                .map_err(|e| e.to_string())?;
            let row = if exact.is_some() {
                exact
            } else {
                conn.query_row(
                    KNOWLEDGE_EXACT_NOCASE_SQL,
                    params![vault_id, &abs],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
            };
            if let Some((path, title)) = row {
                if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                    return Ok(Some(entry));
                }
            }
        }
        let exact: Option<(String, String)> = conn
            .query_row(NOTES_EXACT_SQL, params![&abs], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| e.to_string())?;
        let row = if exact.is_some() {
            exact
        } else {
            conn.query_row(NOTES_EXACT_NOCASE_SQL, params![&abs], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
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
    knowledge_available: bool,
) -> Result<Vec<NoteEntry>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stmt = conn
        .prepare(NOTES_TITLE_SQL)
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![title], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (path, title) = row.map_err(|e| e.to_string())?;
        if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
            if seen.insert(entry.rel_path.to_lowercase()) {
                out.push(entry);
            }
        }
    }
    if out.is_empty() && knowledge_available {
        let mut stmt = conn
            .prepare(KNOWLEDGE_TITLE_SQL)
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
    let has_aliases: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='aliases')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if !has_aliases {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stmt = conn
        .prepare(ALIAS_LOOKUP_SQL)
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
    knowledge_available: bool,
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
            knowledge_available,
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
        if knowledge_available {
            let mut stmt = conn
                .prepare(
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
        let mut stmt = conn
            .prepare(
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
    let root_key = vault_root_key(root);
    let knowledge_available: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='knowledge_notes')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);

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
            knowledge_available,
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
                    knowledge_available,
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
                            knowledge_available,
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
                            knowledge_available,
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
                    let title_hit = lookup_title(
                        conn,
                        vault_id,
                        root,
                        &root_key,
                        key,
                        router,
                        knowledge_available,
                    )?;
                    if let Some(entry) = pick_candidates(title_hit, &from_dir) {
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
                            lookup_alias(conn, root, &root_key, key, router)?;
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
// Explicit edge targets, resolved graph edge cache, degrees and maintenance
// ---------------------------------------------------------------------------

pub const RESOLVED_EDGES_TASK: &str = "resolved_graph_edges";

/// Normalized lookup key stored on `knowledge_edge_targets.target_key`.
pub fn edge_target_key(raw: &str) -> String {
    clean_ref_target(raw).trim().to_lowercase()
}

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

fn table_has_rows(conn: &Connection, table: &str) -> bool {
    if !crate::knowledge::table_exists(conn, table) {
        return false;
    }
    conn.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| {
        r.get::<_, bool>(0)
    })
    .unwrap_or(false)
}

/// Keys under which a target reference may be stored. Every key is lowercase
/// and stripped the same way as `edge_target_key`.
pub fn target_lookup_keys(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    note_path: &str,
    note_id: Option<&str>,
    title: &str,
    aliases: &[String],
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push = |value: &str| {
        let cleaned = clean_ref_target(value).trim().to_lowercase();
        if !cleaned.is_empty() && !keys.contains(&cleaned) {
            keys.push(cleaned);
        }
        let raw_lower = value.trim().to_lowercase();
        if !raw_lower.is_empty() && !keys.contains(&raw_lower) {
            keys.push(raw_lower);
        }
    };
    let title = title.trim();
    if !title.is_empty() {
        push(title);
        push(&format!("{title}.md"));
        let stem = strip_md_ext(title);
        if stem != title {
            push(&stem);
        }
    }
    let rel = relative_slashes(root, Path::new(note_path))
        .or_else(|| relative_slashes_from_key(&vault_root_key(root), note_path));
    if let Some(rel) = rel.as_deref() {
        push(rel);
        let no_ext = strip_md_ext(rel);
        push(&no_ext);
        let basename = rel.rsplit('/').next().unwrap_or(rel);
        push(basename);
        let stem = strip_md_ext(basename);
        push(&stem);
        if !rel.to_lowercase().ends_with(".md") {
            push(&format!("{rel}.md"));
        }
    }
    push(note_path);
    let no_ext_abs = strip_md_ext(note_path);
    if no_ext_abs != note_path {
        push(&no_ext_abs);
    }
    for alias in aliases {
        push(alias);
    }
    if let Some(id) = note_id {
        let _ = id;
    }
    let _ = conn;
    let _ = vault_id;
    keys
}

fn aliases_for_note(conn: &Connection, note_path: &str, note_id: Option<&str>) -> Vec<String> {
    if !crate::knowledge::table_exists(conn, "aliases") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stmt = match conn.prepare(
        "SELECT alias FROM aliases
         WHERE alias IS NOT NULL AND trim(alias)!='' AND (note_id=?1 OR note_id=?2)
         ORDER BY alias COLLATE NOCASE",
    ) {
        Ok(stmt) => stmt,
        Err(_) => return out,
    };
    let second = note_id.unwrap_or(note_path);
    if let Ok(rows) = stmt.query_map(params![note_path, second], |r| r.get::<_, String>(0)) {
        for alias in rows.flatten() {
            if !out.contains(&alias) {
                out.push(alias);
            }
        }
    }
    out
}

/// Replaces `knowledge_edge_targets` rows for one source note from its
/// `knowledge_edges` and legacy `links` rows.
pub fn sync_edge_targets_for_source(
    conn: &Connection,
    vault_id: &str,
    source_id: &str,
) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "knowledge_edge_targets") {
        return Ok(());
    }
    let source_path: Option<String> = conn
        .query_row(
            "SELECT path FROM knowledge_notes WHERE vault_id=?1 AND id=?2 LIMIT 1",
            params![vault_id, source_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .or_else(|| {
            conn.query_row(
                "SELECT path FROM knowledge_notes WHERE vault_id=?1 AND path=?2 LIMIT 1",
                params![vault_id, source_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        });
    let canonical_source = conn
        .query_row(
            "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND (id=?2 OR path=?2) LIMIT 1",
            params![vault_id, source_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| source_id.to_string());
    conn.execute(
        "DELETE FROM knowledge_edge_targets WHERE source=?1 OR source=?2",
        params![canonical_source, source_id],
    )
    .map_err(|e| e.to_string())?;
    let mut insert = conn
        .prepare(
            "INSERT OR REPLACE INTO knowledge_edge_targets(source_block,target_ref,source,target_key)
             VALUES(?1,?2,?3,?4)",
        )
        .map_err(|e| e.to_string())?;
    if crate::knowledge::table_exists(conn, "knowledge_edges") {
        let mut stmt = conn
            .prepare("SELECT source_block, target_ref FROM knowledge_edges WHERE source=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![source_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        let rows: Vec<(String, String)> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (source_block, target_ref) in rows {
            let key = edge_target_key(&target_ref);
            if key.is_empty() {
                continue;
            }
            insert
                .execute(params![source_block, target_ref, canonical_source, key])
                .map_err(|e| e.to_string())?;
        }
    }
    if crate::knowledge::table_exists(conn, "links") {
        let link_source = source_path.clone().unwrap_or_else(|| source_id.to_string());
        let mut stmt = conn
            .prepare("SELECT DISTINCT target FROM links WHERE source=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![link_source], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let targets: Vec<String> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let legacy_block = format!("legacy:{canonical_source}");
        for target in targets {
            let key = edge_target_key(&target);
            if key.is_empty() {
                continue;
            }
            insert
                .execute(params![legacy_block, target, canonical_source, key])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn raw_targets_for_source(
    conn: &Connection,
    source_id: &str,
    source_path: &str,
) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if crate::knowledge::table_exists(conn, "knowledge_edges") {
        let mut stmt = conn
            .prepare("SELECT DISTINCT target_ref FROM knowledge_edges WHERE source=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([source_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let target = row.map_err(|e| e.to_string())?;
            let key = clean_ref_target(&target).to_lowercase();
            if key.is_empty() || !seen.insert(key) {
                continue;
            }
            out.push(target);
        }
    }
    if crate::knowledge::table_exists(conn, "links") {
        let mut stmt = conn
            .prepare("SELECT DISTINCT target FROM links WHERE source=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([source_path], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let target = row.map_err(|e| e.to_string())?;
            let key = clean_ref_target(&target).to_lowercase();
            if key.is_empty() || !seen.insert(key) {
                continue;
            }
            out.push(target);
        }
    }
    Ok(out)
}

fn update_graph_node_degree(conn: &Connection, vault_id: &str, node_id: &str) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "graph_node_degree") {
        return Ok(());
    }
    let degree: i64 = conn
        .query_row(
            "SELECT count(*) FROM (
                SELECT DISTINCT CASE WHEN source=?1 THEN target ELSE source END AS other
                FROM resolved_graph_edges
                WHERE source=?1 OR target=?1
             )",
            [node_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO graph_node_degree(vault_id,note_id,degree) VALUES(?1,?2,?3)
         ON CONFLICT(vault_id,note_id) DO UPDATE SET degree=excluded.degree",
        params![vault_id, node_id, degree],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn delete_graph_node_degree(conn: &Connection, vault_id: &str, node_id: &str) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "graph_node_degree") {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2",
        params![vault_id, node_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn resolved_edge_targets_for_source(
    conn: &Connection,
    source_path: &str,
) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT target FROM resolved_graph_edges WHERE source=?1 ORDER BY target")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([source_path], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Recomputes `resolved_graph_edges` and `graph_node_degree` rows for one
/// source note. `source_id` is the knowledge note id when known.
pub fn refresh_resolved_edges_for_source(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    source_path: &str,
    source_id: Option<&str>,
) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "resolved_graph_edges") {
        return Ok(());
    }
    let source_abs = crate::path_util::path_id(Path::new(source_path));
    let old_targets = resolved_edge_targets_for_source(conn, &source_abs)?;
    let notes_id: Option<String> = if let Some(id) = source_id {
        Some(id.to_string())
    } else {
        conn.query_row(
            "SELECT id FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0 LIMIT 1",
            params![vault_id, source_path],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    };
    let mut new_targets: Vec<String> = Vec::new();
    if let Some(source_id) = notes_id.as_deref() {
        let raw_targets = raw_targets_for_source(conn, source_id, &source_abs)?;
        if !raw_targets.is_empty() {
            let resolved = resolve_note_refs_with_conn(
                conn,
                vault_id,
                root,
                Some(&source_abs),
                &raw_targets,
                router,
            )?;
            for (raw, item) in raw_targets.iter().zip(resolved.into_iter()) {
                if item.exists {
                    let target_abs = crate::path_util::path_id(Path::new(&item.path));
                    if crate::path_util::compare_key(&target_abs)
                        == crate::path_util::compare_key(&source_abs)
                    {
                        continue;
                    }
                    if !new_targets.iter().any(|existing| {
                        crate::path_util::compare_key(existing)
                            == crate::path_util::compare_key(&target_abs)
                    }) {
                        new_targets.push(target_abs);
                    }
                } else {
                    if citation_target(raw) {
                        continue;
                    }
                    let ghost = clean_ref_target(raw);
                    let ghost = if let Some(router) = router {
                        if !ghost.is_empty() && ghost.contains('/') {
                            router.remap_logical_rel(&ghost)
                        } else {
                            ghost
                        }
                    } else {
                        ghost
                    };
                    if ghost.is_empty() {
                        continue;
                    }
                    if !new_targets.iter().any(|existing| existing == &ghost) {
                        new_targets.push(ghost);
                    }
                }
            }
        }
    }
    conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1",
        [&source_abs],
    )
    .map_err(|e| e.to_string())?;
    {
        let mut insert = conn
            .prepare("INSERT OR IGNORE INTO resolved_graph_edges(source,target) VALUES(?1,?2)")
            .map_err(|e| e.to_string())?;
        for target in &new_targets {
            insert
                .execute(params![&source_abs, target])
                .map_err(|e| e.to_string())?;
        }
    }
    let mut touched: HashSet<String> = HashSet::new();
    touched.insert(source_abs.clone());
    for target in old_targets.into_iter().chain(new_targets.into_iter()) {
        touched.insert(target);
    }
    for node in touched {
        update_graph_node_degree(conn, vault_id, &node)?;
    }
    Ok(())
}

/// Removes resolved edges for a deleted/moved source and refreshes degrees.
pub fn clear_resolved_edges_for_source(
    conn: &Connection,
    vault_id: &str,
    source_path: &str,
) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "resolved_graph_edges") {
        return Ok(());
    }
    let source_abs = crate::path_util::path_id(Path::new(source_path));
    let old_targets = resolved_edge_targets_for_source(conn, &source_abs)?;
    conn.execute(
        "DELETE FROM resolved_graph_edges WHERE source=?1",
        [&source_abs],
    )
    .map_err(|e| e.to_string())?;
    for target in old_targets {
        update_graph_node_degree(conn, vault_id, &target)?;
    }
    delete_graph_node_degree(conn, vault_id, &source_abs)?;
    Ok(())
}

fn note_meta_for_keys(
    conn: &Connection,
    vault_id: &str,
    note_path: &str,
) -> Result<Option<(String, String, Vec<String>)>, String> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT id, path, title FROM knowledge_notes
             WHERE vault_id=?1 AND deleted=0 AND (path=?2 OR id=?2) LIMIT 1",
            params![vault_id, note_path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((id, path, title)) = row else {
        return Ok(None);
    };
    let aliases = aliases_for_note(conn, &path, Some(&id));
    Ok(Some((id, title, aliases)))
}

fn placeholder_list(count: usize, start: usize) -> String {
    (0..count)
        .map(|i| format!("?{}", start + i))
        .collect::<Vec<_>>()
        .join(",")
}

/// Collects source note paths whose links may resolve differently after
/// `changed_path` was created, renamed, edited or removed.
fn affected_sources_for_change(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    changed_path: &str,
    keys: &[String],
) -> Result<HashSet<String>, String> {
    let changed_abs = crate::path_util::path_id(Path::new(changed_path));
    let mut sources: HashSet<String> = HashSet::new();
    sources.insert(changed_abs.clone());

    // Sources whose currently resolved edge points at this note.
    if crate::knowledge::table_exists(conn, "resolved_graph_edges") {
        let mut stmt = conn
            .prepare("SELECT DISTINCT source FROM resolved_graph_edges WHERE target=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([&changed_abs], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            if let Ok(source) = row {
                sources.insert(source);
            }
        }
    }

    if keys.is_empty() {
        return Ok(sources);
    }
    let placeholders = placeholder_list(keys.len(), 2);
    let mut add_source_id = |conn: &Connection, source: &str| -> Result<(), String> {
        let path: Option<String> = conn
            .query_row(
                "SELECT path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND (id=?2 OR path=?2) LIMIT 1",
                params![vault_id, source],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(path) = path {
            sources.insert(crate::path_util::path_id(Path::new(&path)));
        } else if crate::path_util::relative_to(root, Path::new(source)).is_some() {
            sources.insert(crate::path_util::path_id(Path::new(source)));
        }
        Ok(())
    };

    if crate::knowledge::table_exists(conn, "knowledge_edge_targets") {
        let sql = format!(
            "SELECT DISTINCT source FROM knowledge_edge_targets WHERE target_key IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len());
        for key in keys {
            binds.push(key);
        }
        let rows = stmt
            .query_map(binds.as_slice(), |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let candidates: Vec<String> = rows.filter_map(Result::ok).collect();
        for source in candidates {
            add_source_id(conn, &source)?;
        }
    }
    // Direct edge fallback keeps correctness even when knowledge_edge_targets
    // was not populated yet (for example an old database opened read-only).
    if crate::knowledge::table_exists(conn, "knowledge_edges") {
        let sql = format!(
            "SELECT DISTINCT n.path
             FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source
             WHERE n.vault_id=?1 AND n.deleted=0 AND e.target_ref COLLATE NOCASE IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
        binds.push(&vault_id);
        for key in keys {
            binds.push(key);
        }
        let rows = stmt
            .query_map(binds.as_slice(), |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            if let Ok(path) = row {
                sources.insert(crate::path_util::path_id(Path::new(&path)));
            }
        }
    }
    if crate::knowledge::table_exists(conn, "links") {
        let sql = format!(
            "SELECT DISTINCT l.source
             FROM links l JOIN knowledge_notes n ON n.path=l.source AND n.vault_id=?1 AND n.deleted=0
             WHERE l.target COLLATE NOCASE IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
        binds.push(&vault_id);
        for key in keys {
            binds.push(key);
        }
        let rows = stmt
            .query_map(binds.as_slice(), |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            if let Ok(path) = row {
                sources.insert(crate::path_util::path_id(Path::new(&path)));
            }
        }
    }
    Ok(sources)
}

/// Incrementally refreshes resolved edges after a note in the vault changed
/// (created, edited, renamed or deleted). Incoming links that resolve to this
/// note are re-resolved too, so duplicate-title/folder tie-breakers stay exact.
pub fn update_resolved_edges_for_note(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    note_path: &str,
    router: Option<&PathRouter>,
) -> Result<(), String> {
    let root = if vault_root.as_os_str().is_empty() {
        root_for_vault(conn, vault_id)?
    } else {
        vault_root.to_path_buf()
    };
    let changed_abs = crate::path_util::path_id(Path::new(note_path));
    let meta = note_meta_for_keys(conn, vault_id, &changed_abs)?;
    let keys = if let Some((id, title, aliases)) = meta.as_ref() {
        target_lookup_keys(
            conn,
            vault_id,
            &root,
            &changed_abs,
            Some(id.as_str()),
            title,
            aliases,
        )
    } else {
        let stem = Path::new(&changed_abs)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let aliases = aliases_for_note(conn, &changed_abs, None);
        target_lookup_keys(conn, vault_id, &root, &changed_abs, None, &stem, &aliases)
    };
    let mut sources = affected_sources_for_change(conn, vault_id, &root, &changed_abs, &keys)?;
    // Also refresh sources that currently resolve to this note by path/id.
    if let Some(source) = conn
        .query_row(
            "SELECT path FROM knowledge_notes WHERE vault_id=?1 AND deleted=0 AND id=?2 LIMIT 1",
            params![vault_id, changed_abs],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        sources.insert(crate::path_util::path_id(Path::new(&source)));
    }
    // Refresh changed note last so its own outgoing set reflects DB state.
    let mut ordered: Vec<String> = sources.into_iter().collect();
    ordered.sort();
    for source in ordered {
        let is_deleted = conn
            .query_row(
                "SELECT deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![vault_id, &source],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .map_or(false, |deleted| deleted != 0);
        if is_deleted {
            clear_resolved_edges_for_source(conn, vault_id, &source)?;
        } else {
            refresh_resolved_edges_for_source(conn, vault_id, &root, router, &source, None)?;
        }
    }
    Ok(())
}

/// Handles a note path move (and possibly title change): re-points resolved
/// rows and re-resolves both the moved note and incoming references.
pub fn update_resolved_edges_after_note_move(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    old_path: &str,
    new_path: &str,
    router: Option<&PathRouter>,
) -> Result<(), String> {
    let root = if vault_root.as_os_str().is_empty() {
        root_for_vault(conn, vault_id)?
    } else {
        vault_root.to_path_buf()
    };
    let old_abs = crate::path_util::path_id(Path::new(old_path));
    let new_abs = crate::path_util::path_id(Path::new(new_path));
    if crate::knowledge::table_exists(conn, "resolved_graph_edges") {
        conn.execute(
            "UPDATE OR IGNORE resolved_graph_edges SET source=?1 WHERE source=?2",
            params![&new_abs, &old_abs],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM resolved_graph_edges WHERE source=?1",
            [&old_abs],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE OR IGNORE resolved_graph_edges SET target=?1 WHERE target=?2",
            params![&new_abs, &old_abs],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM resolved_graph_edges WHERE target=?1",
            [&old_abs],
        )
        .map_err(|e| e.to_string())?;
        // Any source previously pointing at the old location must re-resolve.
        for source in [new_abs.clone()] {
            let _ = resolved_edge_targets_for_source(conn, &source)?;
        }
    }
    let old_stem = Path::new(&old_abs)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let meta = note_meta_for_keys(conn, vault_id, &new_abs)?;
    let mut keys = Vec::new();
    if let Some((id, title, aliases)) = meta.as_ref() {
        keys.extend(target_lookup_keys(
            conn,
            vault_id,
            &root,
            &new_abs,
            Some(id.as_str()),
            title,
            aliases,
        ));
    } else {
        let aliases = aliases_for_note(conn, &new_abs, None);
        keys.extend(target_lookup_keys(
            conn, vault_id, &root, &new_abs, None, &old_stem, &aliases,
        ));
    }
    keys.extend(target_lookup_keys(
        conn, vault_id, &root, &old_abs, None, &old_stem, &[],
    ));
    keys.sort();
    keys.dedup();
    let mut sources = affected_sources_for_change(conn, vault_id, &root, &new_abs, &keys)?;
    let mut old_sources = affected_sources_for_change(conn, vault_id, &root, &old_abs, &keys)?;
    sources.extend(old_sources.drain());
    sources.insert(new_abs.clone());
    let mut ordered: Vec<String> = sources.into_iter().collect();
    ordered.sort();
    for source in ordered {
        let exists = conn
            .query_row(
                "SELECT deleted FROM knowledge_notes WHERE vault_id=?1 AND path=?2",
                params![vault_id, &source],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match exists {
            Some(0) => {
                refresh_resolved_edges_for_source(conn, vault_id, &root, router, &source, None)?
            }
            _ => clear_resolved_edges_for_source(conn, vault_id, &source)?,
        }
    }
    Ok(())
}

/// True once a full `rebuild_resolved_edges` pass has completed for the vault.
pub fn resolved_edges_ready(conn: &Connection, vault_id: &str) -> bool {
    if !crate::knowledge::table_exists(conn, "maintenance_state") {
        return false;
    }
    conn.query_row(
        "SELECT state FROM maintenance_state WHERE vault_id=?1 AND task=?2",
        params![vault_id, RESOLVED_EDGES_TASK],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .is_some_and(|state| state == "done")
}

fn set_maintenance_state(
    conn: &Connection,
    vault_id: &str,
    state: &str,
    cursor: Option<&str>,
) -> Result<(), String> {
    if !crate::knowledge::table_exists(conn, "maintenance_state") {
        return Ok(());
    }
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

/// Processes one resumable batch of `rebuild_resolved_edges`. Returns
/// `(sources_processed, done)`. Cursor and state live in `maintenance_state`.
pub fn rebuild_resolved_edges_step(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: Option<&PathRouter>,
    batch_size: usize,
) -> Result<(usize, bool), String> {
    let root = if vault_root.as_os_str().is_empty() {
        root_for_vault(conn, vault_id)?
    } else {
        vault_root.to_path_buf()
    };
    let batch_size = batch_size.max(1);
    let state_row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT state, cursor FROM maintenance_state WHERE vault_id=?1 AND task=?2",
            params![vault_id, RESOLVED_EDGES_TASK],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let mut cursor = match state_row {
        Some((state, cursor)) if state == "running" => cursor.unwrap_or_default(),
        _ => {
            // Start a fresh rebuild.
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            if crate::knowledge::table_exists(&tx, "resolved_graph_edges") {
                let root_key = vault_root_key(&root);
                let prefix = crate::vault_tree::vault_path_prefix(&root_key);
                let upper = crate::vault_tree::prefix_upper_bound(&prefix);
                tx.execute(
                    "DELETE FROM resolved_graph_edges WHERE source >= ?1 AND source < ?2",
                    params![&prefix, &upper],
                )
                .map_err(|e| e.to_string())?;
            }
            if crate::knowledge::table_exists(&tx, "graph_node_degree") {
                tx.execute(
                    "DELETE FROM graph_node_degree WHERE vault_id=?1",
                    [vault_id],
                )
                .map_err(|e| e.to_string())?;
            }
            if crate::knowledge::table_exists(&tx, "knowledge_edge_targets") {
                tx.execute(
                    "DELETE FROM knowledge_edge_targets WHERE source IN (SELECT id FROM knowledge_notes WHERE vault_id=?1)",
                    [vault_id],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
                 VALUES(?1,?2,'running','',unixepoch())
                 ON CONFLICT(vault_id,task) DO UPDATE SET state='running',cursor='',updated_at=excluded.updated_at",
                params![vault_id, RESOLVED_EDGES_TASK],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            String::new()
        }
    };
    let batch: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, path, title FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0 AND path > ?2
                 ORDER BY path LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![vault_id, &cursor, batch_size as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    if batch.is_empty() {
        set_maintenance_state(conn, vault_id, "done", None)?;
        return Ok((0, true));
    }
    let processed = batch.len();
    for (id, path, _title) in &batch {
        sync_edge_targets_for_source(conn, vault_id, id)?;
        refresh_resolved_edges_for_source(conn, vault_id, &root, router, path, Some(id))?;
    }
    cursor = batch.last().map(|(_, path, _)| path.clone()).unwrap_or(cursor);
    // Check whether another batch remains.
    let next_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM knowledge_notes
             WHERE vault_id=?1 AND deleted=0 AND path > ?2)",
            params![vault_id, &cursor],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|e| e.to_string())?;
    if next_exists {
        set_maintenance_state(conn, vault_id, "running", Some(&cursor))?;
        Ok((processed, false))
    } else {
        set_maintenance_state(conn, vault_id, "done", None)?;
        Ok((processed, true))
    }
}

/// Rebuilds `knowledge_edge_targets`, `resolved_graph_edges` and
/// `graph_node_degree` for a vault in resumable batches. Safe to call again
/// after interruption; progress is tracked in `maintenance_state`.
pub fn rebuild_resolved_edges(
    conn: &Connection,
    vault_id: &str,
    vault_root: &Path,
    router: Option<&PathRouter>,
    batch_size: usize,
) -> Result<usize, String> {
    let mut total = 0usize;
    loop {
        let (processed, done) =
            rebuild_resolved_edges_step(conn, vault_id, vault_root, router, batch_size)?;
        total += processed;
        if done {
            break;
        }
    }
    Ok(total)
}

/// Returns all `(source, target)` rows for the active vault using the vault
/// path prefix range on `resolved_graph_edges`.
pub fn resolved_edges_for_vault(
    conn: &Connection,
    root: &Path,
) -> Result<Vec<(String, String)>, String> {
    if !crate::knowledge::table_exists(conn, "resolved_graph_edges") {
        return Ok(Vec::new());
    }
    let root_key = vault_root_key(root);
    let prefix = crate::vault_tree::vault_path_prefix(&root_key);
    let upper = crate::vault_tree::prefix_upper_bound(&prefix);
    let mut stmt = conn
        .prepare(
            "SELECT source, target FROM resolved_graph_edges
             WHERE source >= ?1 AND source < ?2
             ORDER BY source, target",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![&prefix, &upper], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

/// Resolves explicit outgoing links of a source note to canonical target note
/// paths, using the resolved edge cache when the rebuild is complete.
pub fn explicit_target_paths_for_source(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    source_id: &str,
    source_path: &str,
    router: Option<&PathRouter>,
) -> Result<Vec<String>, String> {
    let source_abs = crate::path_util::path_id(Path::new(source_path));
    if resolved_edges_ready(conn, vault_id) {
        let rows = resolved_edge_targets_for_source(conn, &source_abs)?;
        let mut out = Vec::new();
        for target in rows {
            if !crate::vault_tree::vault_path_prefix(&vault_root_key(root))
                .is_empty()
                && crate::path_util::relative_to(root, Path::new(&target)).is_some()
            {
                out.push(target);
            }
        }
        return Ok(out);
    }
    let raw = raw_targets_for_source(conn, source_id, &source_abs)?;
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let resolved = resolve_note_refs_with_conn(
        conn,
        vault_id,
        root,
        Some(&source_abs),
        &raw,
        router,
    )?;
    let mut out: Vec<String> = Vec::new();
    for item in resolved {
        if !item.exists {
            continue;
        }
        let target_abs = crate::path_util::path_id(Path::new(&item.path));
        if crate::path_util::compare_key(&target_abs) == crate::path_util::compare_key(&source_abs) {
            continue;
        }
        if !out.iter().any(|existing| {
            crate::path_util::compare_key(existing)
                == crate::path_util::compare_key(&target_abs)
        }) {
            out.push(target_abs);
        }
    }
    Ok(out)
}

/// Resolved explicit incoming backlinks for a target note: source path, source
/// title and 1-based start line. Looks up `knowledge_edge_targets.target_key`
/// first and verifies each candidate with the canonical resolver.
pub fn incoming_explicit_edges(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    target_id: &str,
    target_path: &str,
    target_title: &str,
    aliases: &[String],
    router: Option<&PathRouter>,
) -> Result<Vec<(String, String, i64)>, String> {
    let target_abs = crate::path_util::path_id(Path::new(target_path));
    let target_rel = relative_slashes(root, Path::new(&target_abs))
        .or_else(|| relative_slashes_from_key(&vault_root_key(root), &target_abs));
    let keys = target_lookup_keys(
        conn,
        vault_id,
        root,
        &target_abs,
        Some(target_id),
        target_title,
        aliases,
    );
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = placeholder_list(keys.len(), 2);
    struct Candidate {
        source_id: String,
        target_ref: String,
        start_line: i64,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let push_candidate = |candidates: &mut Vec<Candidate>,
                          seen: &mut HashSet<(String, String)>,
                          source_id: String,
                          target_ref: String,
                          start_line: i64| {
        if seen.insert((source_id.clone(), target_ref.clone())) {
            candidates.push(Candidate {
                source_id,
                target_ref,
                start_line,
            });
        }
    };

    let mut use_direct = true;
    if crate::knowledge::table_exists(conn, "knowledge_edge_targets") {
        let sql = format!(
            "SELECT DISTINCT kt.source, kt.target_ref, kt.source_block
             FROM knowledge_edge_targets kt
             JOIN knowledge_notes n ON n.id=kt.source AND n.vault_id=?1 AND n.deleted=0
             WHERE kt.target_key IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
        binds.push(&vault_id);
        for key in &keys {
            binds.push(key);
        }
        let rows = stmt
            .query_map(binds.as_slice(), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let rows: Vec<(String, String, String)> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if !rows.is_empty() {
            use_direct = false;
        }
        for (source_id, target_ref, source_block) in rows {
            let start_line: i64 = if source_block.starts_with("legacy:") {
                1
            } else {
                conn.query_row(
                    "SELECT COALESCE(MIN(start_line),1) FROM knowledge_edges
                     WHERE source_block=?1 AND target_ref=?2",
                    params![source_block, target_ref],
                    |r| r.get(0),
                )
                .unwrap_or(1)
            };
            push_candidate(
                &mut candidates,
                &mut seen,
                source_id,
                target_ref,
                start_line,
            );
        }
    }
    if use_direct {
        if crate::knowledge::table_exists(conn, "knowledge_edges") {
            let sql = format!(
                "SELECT DISTINCT e.source, e.target_ref, e.start_line
                 FROM knowledge_edges e JOIN knowledge_notes n ON n.id=e.source
                 WHERE n.vault_id=?1 AND n.deleted=0 AND e.target_ref COLLATE NOCASE IN ({placeholders})"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
            binds.push(&vault_id);
            for key in &keys {
                binds.push(key);
            }
            let rows = stmt
                .query_map(binds.as_slice(), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (source_id, target_ref, start_line) = row.map_err(|e| e.to_string())?;
                push_candidate(
                    &mut candidates,
                    &mut seen,
                    source_id,
                    target_ref,
                    start_line,
                );
            }
        }
        if crate::knowledge::table_exists(conn, "links") {
            let sql = format!(
                "SELECT DISTINCT n.id, l.target, 1
                 FROM links l JOIN knowledge_notes n ON n.path=l.source
                 WHERE n.vault_id=?1 AND n.deleted=0 AND l.target COLLATE NOCASE IN ({placeholders})"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(keys.len() + 1);
            binds.push(&vault_id);
            for key in &keys {
                binds.push(key);
            }
            let rows = stmt
                .query_map(binds.as_slice(), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (source_id, target_ref, start_line) = row.map_err(|e| e.to_string())?;
                push_candidate(
                    &mut candidates,
                    &mut seen,
                    source_id,
                    target_ref,
                    start_line,
                );
            }
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    // Group by source note so verification uses one resolver batch per source.
    let mut by_source: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for candidate in candidates {
        by_source
            .entry(candidate.source_id)
            .or_default()
            .push((candidate.target_ref, candidate.start_line));
    }
    let mut out: Vec<(String, String, i64)> = Vec::new();
    for (source_id, refs) in by_source {
        let source_row: Option<(String, String)> = conn
            .query_row(
                "SELECT path, title FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0 AND id=?2 LIMIT 1",
                params![vault_id, &source_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((source_path, source_title)) = source_row else {
            continue;
        };
        let source_abs = crate::path_util::path_id(Path::new(&source_path));
        if crate::path_util::compare_key(&source_abs) == crate::path_util::compare_key(&target_abs) {
            continue;
        }
        let raw: Vec<String> = refs.iter().map(|(target_ref, _)| target_ref.clone()).collect();
        let resolved = resolve_note_refs_with_conn(
            conn,
            vault_id,
            root,
            Some(&source_abs),
            &raw,
            router,
        )?;
        for ((_, start_line), item) in refs.iter().zip(resolved.into_iter()) {
            if !item.exists {
                continue;
            }
            let matches = target_rel
                .as_deref()
                .is_some_and(|rel| item.relative_path.eq_ignore_ascii_case(rel))
                || crate::path_util::compare_key(&crate::path_util::path_id(Path::new(&item.path)))
                    == crate::path_util::compare_key(&target_abs);
            if matches {
                out.push((source_abs.clone(), source_title.clone(), *start_line));
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Convenience wrapper used by mention scanning and backlink checks.
pub fn explicit_sources_for_target(
    conn: &Connection,
    vault_id: &str,
    target_id: &str,
    target_path: &str,
    target_title: &str,
    aliases: &[String],
) -> Result<HashSet<String>, String> {
    let root = root_for_vault(conn, vault_id)?;
    let rows = incoming_explicit_edges(
        conn,
        vault_id,
        &root,
        target_id,
        target_path,
        target_title,
        aliases,
        None,
    )?;
    Ok(rows.into_iter().map(|(source_path, _, _)| source_path).collect())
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
        let start = Instant::now();
        let root_snapshot = crate::vault_tree::snapshot_from_db(
            conn,
            root,
            &root_key,
            &router,
            "",
            0,
            100,
        )
        .unwrap();
        let root_elapsed = start.elapsed();
        assert!(
            root_elapsed < Duration::from_millis(50),
            "root snapshot took {root_elapsed:?}"
        );
        assert_eq!(root_snapshot.total_notes, total_notes);
        assert_eq!(root_snapshot.total_folders, folder_count);
        assert!(root_snapshot.folders.len() == folder_count);
        assert!(root_snapshot.notes.is_empty());

        let start = Instant::now();
        let child_snapshot = crate::vault_tree::snapshot_from_db(
            conn,
            root,
            &root_key,
            &router,
            "Sub",
            0,
            100,
        )
        .unwrap();
        let child_elapsed = start.elapsed();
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
        let start = Instant::now();
        let resolved = resolve_note_refs_with_conn(
            conn,
            &vault_id,
            root,
            Some(from_path),
            &targets,
            Some(&router),
        )
        .unwrap();
        let resolve_elapsed = start.elapsed();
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

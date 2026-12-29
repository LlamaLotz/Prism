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
use std::path::Path;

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
                let list = resolver.by_title_lower.entry(stem_lower).or_default();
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
        // 3. suffix path match when target contains '/'.
        if cleaned.contains('/') {
            let lower = cleaned.trim_matches('/').to_lowercase();
            let lower_no_ext = strip_md_ext(&lower);
            let candidates: Vec<usize> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    let rel = entry.rel_path.to_lowercase();
                    let rel_no_ext = strip_md_ext(&rel);
                    rel.ends_with(&format!("/{lower}"))
                        || rel_no_ext.ends_with(&format!("/{lower_no_ext}"))
                        || rel == lower
                        || rel_no_ext == lower_no_ext
                })
                .map(|(idx, _)| idx)
                .collect();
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
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT path, title FROM knowledge_notes
                     WHERE vault_id=?1 AND deleted=0 AND path = ?2 COLLATE NOCASE LIMIT 1",
                    params![vault_id, abs],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((path, title)) = row {
                if let Some(entry) = row_to_candidate(root, root_key, router, &path, title) {
                    return Ok(Some(entry));
                }
            }
        }
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT id, title FROM notes WHERE id = ?1 COLLATE NOCASE LIMIT 1",
                params![abs],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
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
        .prepare("SELECT id, title FROM notes WHERE title = ?1 COLLATE NOCASE")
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
            .prepare(
                "SELECT path, title FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0 AND title = ?2 COLLATE NOCASE",
            )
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
        .prepare(
            "SELECT a.note_id, COALESCE(n.title, ''), COALESCE(n.path, a.note_id)
             FROM aliases a LEFT JOIN notes n ON n.id=a.note_id
             WHERE a.alias = ?1 COLLATE NOCASE",
        )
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
    let lower = target.trim_matches('/').to_lowercase();
    let no_ext = strip_md_ext(&lower);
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
        if p.is_absolute() {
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

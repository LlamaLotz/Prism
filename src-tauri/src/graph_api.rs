//! Paged, binary, and indexed graph read commands for 1M-note vaults.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use crate::db::{GraphLinkMeta, GraphNodeMeta};
use crate::relocation::PathRouter;

pub const NODE_KIND_NOTE: u8 = 0;
pub const NODE_KIND_FOLDER: u8 = 1;
pub const NODE_KIND_TOPIC: u8 = 2;
pub const NODE_KIND_MISSING: u8 = 3;

pub const EDGE_KIND_LINK: u8 = 0;
pub const EDGE_KIND_CONTAINS: u8 = 1;
pub const EDGE_KIND_TOPIC: u8 = 2;

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetGraphNeighborhoodRequest {
    pub active_note_path: Option<String>,
    pub focus_id: Option<String>,
    pub max_nodes: Option<usize>,
    pub include_topics: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNeighborhoodPayload {
    pub version: u64,
    pub total_nodes: usize,
    pub total_links: usize,
    pub truncated: bool,
    pub hidden_topics: usize,
    pub nodes: Vec<GraphNodeMeta>,
    pub links: Vec<GraphLinkMeta>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetGraphBinaryRequest {
    pub include_folders: Option<bool>,
    pub include_topics: Option<bool>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetGraphNodesRequest {
    pub graph_version: u64,
    pub include_folders: Option<bool>,
    pub include_topics: Option<bool>,
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodeRecord {
    pub index: u32,
    pub id: String,
    pub path: String,
    pub title: String,
    pub kind: String,
    pub exists: bool,
    pub links_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodesPage {
    pub stale: bool,
    pub items: Vec<GraphNodeRecord>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FindGraphNodesRequest {
    pub graph_version: u64,
    pub include_folders: Option<bool>,
    pub include_topics: Option<bool>,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodeMatch {
    pub id: String,
    pub index: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodeMatchesPage {
    pub stale: bool,
    pub items: Vec<GraphNodeMatch>,
}

#[derive(Clone, Debug)]
struct ModelNode {
    id: String,
    title: String,
    exists: bool,
    kind: u8,
    folder_path: Option<String>,
    tag: Option<String>,
    degree: u32,
}

#[derive(Clone, Copy, Debug)]
struct ModelEdge {
    source: u32,
    target: u32,
    kind: u8,
}

#[derive(Clone, Debug)]
struct GraphModel {
    version: u64,
    nodes: Vec<ModelNode>,
    edges: Vec<ModelEdge>,
    hidden_topic_count: usize,
}

fn js_str_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn top_folder_of_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let segments: Vec<&str> = normalized
        .split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    segments
        .first()
        .map(|segment| segment.to_lowercase())
        .unwrap_or_default()
}

fn folder_key_for_node(node: &ModelNode) -> String {
    if node.kind == NODE_KIND_FOLDER {
        let raw = node
            .folder_path
            .clone()
            .unwrap_or_else(|| node.title.trim_start_matches("📁 ").to_string());
        let folder = top_folder_of_path(&raw);
        return if folder.is_empty() {
            "dir:root".to_string()
        } else {
            format!("dir:{folder}")
        };
    }
    if let Some(folder_path) = node.folder_path.as_deref() {
        let folder = top_folder_of_path(folder_path);
        if !folder.is_empty() {
            return format!("dir:{folder}");
        }
    }
    let raw = node.id.replace('\\', "/");
    let trimmed = raw.trim_matches('/');
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() >= 2 {
        let first = segments[0].to_lowercase();
        if !first.is_empty() {
            return format!("dir:{first}");
        }
    }
    String::new()
}

fn first_word_of_node(node: &ModelNode) -> String {
    let raw = if !node.title.is_empty() {
        node.title.clone()
    } else {
        node.id.clone()
    };
    let basename = raw
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let lower = basename.to_lowercase();
    let stripped = if lower.ends_with(".md") {
        &basename[..basename.len() - 3]
    } else {
        basename.as_str()
    };
    let mut cleaned = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        if ch.is_alphanumeric() || ch.is_whitespace() {
            for lower in ch.to_lowercase() {
                cleaned.push(lower);
            }
        } else {
            cleaned.push(' ');
        }
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let significant = words
        .iter()
        .copied()
        .find(|word| word.encode_utf16().count() >= 3);
    significant
        .or_else(|| words.first().copied())
        .unwrap_or("")
        .to_string()
}

fn fnv1a_utf16(value: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for unit in value.encode_utf16() {
        hash ^= unit as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn compute_domains(nodes: &[ModelNode], edges: &[ModelEdge]) -> (Vec<u32>, Vec<u32>) {
    let count = nodes.len();
    if count == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut parent: Vec<usize> = (0..count).collect();
    let mut sizes: Vec<u32> = vec![1; count];
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let union = |parent: &mut Vec<usize>, sizes: &mut Vec<u32>, a: usize, b: usize| {
        let mut ra = find(parent, a);
        let mut rb = find(parent, b);
        if ra == rb {
            return;
        }
        if sizes[ra] < sizes[rb] {
            std::mem::swap(&mut ra, &mut rb);
        }
        parent[rb] = ra;
        sizes[ra] += sizes[rb];
    };
    let mut topic_vote: Vec<Option<String>> = vec![None; count];
    for edge in edges {
        if edge.kind == EDGE_KIND_CONTAINS {
            continue;
        }
        let a = edge.source as usize;
        let b = edge.target as usize;
        if a >= count || b >= count {
            continue;
        }
        let ka = nodes[a].kind;
        let kb = nodes[b].kind;
        if edge.kind == EDGE_KIND_TOPIC || ka == NODE_KIND_TOPIC || kb == NODE_KIND_TOPIC {
            let topic_idx = if ka == NODE_KIND_TOPIC {
                Some(a)
            } else if kb == NODE_KIND_TOPIC {
                Some(b)
            } else {
                None
            };
            let Some(topic_idx) = topic_idx else {
                continue;
            };
            let note_idx = if topic_idx == a { b } else { a };
            if nodes[note_idx].kind == NODE_KIND_TOPIC || nodes[note_idx].kind == NODE_KIND_FOLDER
            {
                continue;
            }
            let raw = nodes[topic_idx]
                .tag
                .clone()
                .unwrap_or_else(|| nodes[topic_idx].title.clone());
            let raw = raw
                .trim_start_matches('@')
                .trim()
                .to_lowercase();
            if raw.is_empty() {
                continue;
            }
            let replace = match &topic_vote[note_idx] {
                None => true,
                Some(previous) => js_str_cmp(&raw, previous) == std::cmp::Ordering::Less,
            };
            if replace {
                topic_vote[note_idx] = Some(raw);
            }
            continue;
        }
        if ka == NODE_KIND_FOLDER || kb == NODE_KIND_FOLDER {
            continue;
        }
        union(&mut parent, &mut sizes, a, b);
    }
    let mut component_rep: HashMap<usize, String> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        let root = find(&mut parent, i);
        let replace = match component_rep.get(&root) {
            None => true,
            Some(previous) => js_str_cmp(&node.id, previous) == std::cmp::Ordering::Less,
        };
        if replace {
            component_rep.insert(root, node.id.clone());
        }
    }
    let mut keys: Vec<String> = Vec::with_capacity(count);
    let mut label_set: HashSet<String> = HashSet::new();
    for (i, node) in nodes.iter().enumerate() {
        let mut key = if node.kind == NODE_KIND_TOPIC {
            let tag = node
                .tag
                .clone()
                .unwrap_or_else(|| node.title.clone());
            let tag = tag.trim_start_matches('@').trim().to_lowercase();
            if tag.is_empty() {
                "topic:untagged".to_string()
            } else {
                format!("topic:{tag}")
            }
        } else {
            folder_key_for_node(node)
        };
        if key.is_empty() && node.kind != NODE_KIND_FOLDER {
            if let Some(topic) = topic_vote[i].clone() {
                key = format!("topic:{topic}");
            } else {
                let root = find(&mut parent, i);
                if sizes[root] > 1 {
                    let rep = component_rep
                        .get(&root)
                        .cloned()
                        .unwrap_or_default()
                        .to_lowercase();
                    key = format!("comp:{rep}");
                } else {
                    let word = first_word_of_node(node);
                    key = if word.is_empty() {
                        "misc".to_string()
                    } else {
                        format!("word:{word}")
                    };
                }
            }
        }
        if key.is_empty() {
            key = "misc".to_string();
        }
        label_set.insert(key.clone());
        keys.push(key);
    }
    let mut labels: Vec<String> = label_set.into_iter().collect();
    labels.sort_by(|a, b| js_str_cmp(a, b));
    let index_by_key: HashMap<String, u32> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| (label.clone(), i as u32))
        .collect();
    let domain: Vec<u32> = keys
        .iter()
        .map(|key| index_by_key.get(key).copied().unwrap_or(0))
        .collect();
    let domain_hash: Vec<u32> = labels.iter().map(|label| fnv1a_utf16(label)).collect();
    (domain, domain_hash)
}

struct TopicGroupData {
    id: String,
    title: String,
    tag: String,
    note_ids: Vec<String>,
}

fn query_topic_groups(conn: &Connection, vault_id: &str) -> Result<Vec<TopicGroupData>, String> {
    if !crate::knowledge::table_exists(conn, "tags")
        || !crate::knowledge::table_exists(conn, "knowledge_notes")
    {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT t.tag_name, n.path FROM tags t
             JOIN knowledge_notes n ON n.path=t.note_id
             WHERE n.vault_id=?1 AND n.deleted=0",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([vault_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    struct Group {
        key: String,
        display: String,
        paths: Vec<String>,
        seen: HashSet<String>,
    }
    let mut groups: HashMap<String, Group> = HashMap::new();
    for row in rows {
        let (raw_tag, note_path) = row.map_err(|e| e.to_string())?;
        let Some(display) = crate::db::normalize_tag(&raw_tag) else {
            continue;
        };
        let key = display.to_lowercase();
        if key.is_empty() {
            continue;
        }
        let group = groups.entry(key.clone()).or_insert_with(|| Group {
            key,
            display,
            paths: Vec::new(),
            seen: HashSet::new(),
        });
        if group.seen.insert(note_path.clone()) {
            group.paths.push(note_path);
        }
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by(|a, b| js_str_cmp(&a.key, &b.key));
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        out.push(TopicGroupData {
            id: format!("topic:{}", group.key),
            title: format!("@{}", group.display),
            tag: group.display,
            note_ids: group.paths,
        });
    }
    Ok(out)
}

/// Notes and links, plus the lowercase node id lookup used to add layers.
type NoteGraph = (Vec<ModelNode>, Vec<ModelEdge>, u64, HashMap<String, u32>);

fn build_note_graph_model(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
) -> Result<NoteGraph, String> {
    let version = crate::db::current_graph_version(Some(conn));
    let router_idle = router
        .map(|router| router.active_relocations().is_empty())
        .unwrap_or(true);
    if let Some(behind) = router_idle
        .then(|| crate::resolver::graph_edge_rows(conn, vault_id))
        .flatten()
    {
        let root_key = crate::vault_tree::vault_root_key(root);
        let prefix = crate::resolver::vault_path_range(root).0;
        let mut notes: Vec<(String, String)> = Vec::new();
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
                if let Some(rel) = vault_relative(root, &root_key, &prefix, &path) {
                    notes.push((rel, title));
                }
            }
        }
        if !notes.is_empty() {
            notes.sort_by(|a, b| a.0.cmp(&b.0));
            let mut nodes: Vec<ModelNode> = notes
                .into_iter()
                .map(|(rel, title)| ModelNode {
                    id: rel,
                    title,
                    exists: true,
                    kind: NODE_KIND_NOTE,
                    folder_path: None,
                    tag: None,
                    degree: 0,
                })
                .collect();
            let mut index = lowercase_index(&nodes);
            let edges = link_edges(conn, root, &root_key, &mut nodes, &mut index, behind)?;
            return Ok((nodes, edges, version, index));
        }
    }
    let payload = crate::resolver::build_graph(conn, Some(vault_id), Some(root), router)?;
    let mut nodes: Vec<ModelNode> = payload
        .nodes
        .iter()
        .map(|node| ModelNode {
            id: node.id.clone(),
            title: node.title.clone(),
            exists: node.exists,
            kind: if node.exists {
                NODE_KIND_NOTE
            } else {
                NODE_KIND_MISSING
            },
            folder_path: None,
            tag: None,
            degree: 0,
        })
        .collect();
    let index = lowercase_index(&nodes);
    let mut edges: Vec<ModelEdge> = Vec::new();
    let mut seen: HashSet<(u32, u32)> = HashSet::new();
    for link in &payload.links {
        let Some(&source) = index.get(&link.source.to_lowercase()) else {
            continue;
        };
        let Some(&target) = index.get(&link.target.to_lowercase()) else {
            continue;
        };
        if source == target {
            continue;
        }
        let key = if source <= target {
            (source, target)
        } else {
            (target, source)
        };
        if seen.insert(key) {
            edges.push(ModelEdge {
                source,
                target,
                kind: EDGE_KIND_LINK,
            });
            nodes[source as usize].degree += 1;
            nodes[target as usize].degree += 1;
        }
    }
    Ok((nodes, edges, version, index))
}

fn lowercase_index(nodes: &[ModelNode]) -> HashMap<String, u32> {
    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.to_lowercase(), i as u32))
        .collect()
}

/// Vault-relative spelling of a stored absolute path. Stored paths start with
/// the vault prefix; comparing path components for each of millions of rows is
/// what made the large build slow.
fn vault_relative(root: &Path, root_key: &str, prefix: &str, abs: &str) -> Option<String> {
    match abs.strip_prefix(prefix) {
        Some(rest) => Some(rest.replace('\\', "/")),
        None => crate::vault_tree::relative_slashes(root, Path::new(abs))
            .or_else(|| crate::vault_tree::relative_slashes_from_key(root_key, abs)),
    }
}

/// Streams the resolved rows into index pairs, one per linked pair of nodes.
/// Missing targets are appended to `nodes` in id order.
fn link_edges(
    conn: &Connection,
    root: &Path,
    root_key: &str,
    nodes: &mut Vec<ModelNode>,
    index: &mut HashMap<String, u32>,
    behind: bool,
) -> Result<Vec<ModelEdge>, String> {
    let note_count = nodes.len() as u32;
    let range = crate::resolver::vault_path_range(root);
    let relative = |abs: &str| vault_relative(root, root_key, &range.0, abs);
    // Lowercase id -> position in `ghosts`, in order of first appearance.
    let mut ghost_index: HashMap<String, u32> = HashMap::new();
    let mut ghosts: Vec<String> = Vec::new();
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT source, target FROM resolved_graph_edges
             WHERE source>=?1 AND source<?2 ORDER BY source, target",
        )
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params![range.0, range.1])
        .map_err(|e| e.to_string())?;
    // Rows come ordered by source, so each source is resolved once.
    let mut current = String::new();
    let mut source: Option<u32> = None;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let source_abs = row
            .get_ref(0)
            .and_then(|v| Ok(v.as_str()?))
            .map_err(|e| e.to_string())?;
        if source_abs != current {
            source = relative(source_abs).and_then(|rel| index.get(&rel.to_lowercase()).copied());
            current.clear();
            current.push_str(source_abs);
        }
        let Some(source) = source else {
            continue;
        };
        let raw: String = row.get(1).map_err(|e| e.to_string())?;
        let gone = behind && crate::resolver::gone_note(&raw, &range.0);
        let target_rel = relative(&raw);
        let in_vault = target_rel.is_some();
        let id = target_rel.unwrap_or(raw);
        let key = id.to_lowercase();
        let note = in_vault.then(|| index.get(&key).copied()).flatten();
        if gone && note.is_none() {
            continue;
        }
        let target = note.unwrap_or_else(|| {
            note_count
                + *ghost_index.entry(key).or_insert_with(|| {
                    ghosts.push(id);
                    ghosts.len() as u32 - 1
                })
        });
        if source != target {
            pairs.push((source, target));
        }
    }

    let mut order: Vec<u32> = (0..ghosts.len() as u32).collect();
    order.sort_by(|&a, &b| ghosts[a as usize].cmp(&ghosts[b as usize]));
    let mut position = vec![0u32; ghosts.len()];
    for (new, &old) in order.iter().enumerate() {
        position[old as usize] = note_count + new as u32;
    }
    for (key, old) in ghost_index {
        index.insert(key, position[old as usize]);
    }
    for &old in &order {
        let id = std::mem::take(&mut ghosts[old as usize]);
        nodes.push(ModelNode {
            title: id.clone(),
            id,
            exists: false,
            kind: NODE_KIND_MISSING,
            folder_path: None,
            tag: None,
            degree: 0,
        });
    }
    for pair in &mut pairs {
        if pair.1 >= note_count {
            pair.1 = position[(pair.1 - note_count) as usize];
        }
    }
    // Stable, so the first direction seen is the one kept.
    let undirected = |&(a, b): &(u32, u32)| (a.min(b), a.max(b));
    pairs.sort_by_key(undirected);
    pairs.dedup_by_key(|pair| undirected(pair));
    let mut edges = Vec::with_capacity(pairs.len());
    for (source, target) in pairs {
        edges.push(ModelEdge {
            source,
            target,
            kind: EDGE_KIND_LINK,
        });
        nodes[source as usize].degree += 1;
        nodes[target as usize].degree += 1;
    }
    Ok(edges)
}

fn build_graph_model(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    include_folders: bool,
    include_topics: bool,
) -> Result<GraphModel, String> {
    let (mut nodes, mut edges, version, mut index) =
        build_note_graph_model(conn, vault_id, root, router)?;
    let note_count = nodes.len();
    if include_folders {
        let root_key = crate::vault_tree::vault_root_key(root);
        let mut folder_paths: HashSet<String> = HashSet::new();
        if crate::knowledge::table_exists(conn, "vault_folders") {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT rel_path FROM vault_folders WHERE vault_root=?1",
            ) {
                if let Ok(rows) = stmt.query_map([&root_key], |r| r.get::<_, String>(0)) {
                    for rel in rows.flatten() {
                        let rel = rel.trim_matches('/').replace('\\', "/");
                        if !rel.is_empty() {
                            folder_paths.insert(rel);
                        }
                    }
                }
            }
        }
        for node in nodes.iter().take(note_count) {
            if node.kind != NODE_KIND_NOTE || !node.exists {
                continue;
            }
            let parts: Vec<&str> = node.id.split('/').filter(|p| !p.is_empty()).collect();
            if parts.len() >= 2 {
                let mut prefix = String::new();
                for part in &parts[..parts.len() - 1] {
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    prefix.push_str(part);
                    folder_paths.insert(prefix.clone());
                }
            }
        }
        let mut folders: Vec<String> = folder_paths.into_iter().collect();
        folders.sort();
        for folder in &folders {
            let id = format!("folder:{folder}");
            let idx = nodes.len() as u32;
            index.insert(id.to_lowercase(), idx);
            nodes.push(ModelNode {
                id,
                title: format!("📁 {folder}"),
                exists: true,
                kind: NODE_KIND_FOLDER,
                folder_path: Some(folder.clone()),
                tag: None,
                degree: 0,
            });
        }
        let mut contains: Vec<(String, String)> = Vec::new();
        for folder in &folders {
            let parent = folder
                .rsplit_once('/')
                .map(|(parent, _)| parent.to_string())
                .unwrap_or_default();
            if !parent.is_empty() {
                contains.push((format!("folder:{parent}"), format!("folder:{folder}")));
            }
        }
        for node in nodes.iter().take(note_count) {
            if node.kind != NODE_KIND_NOTE || !node.exists {
                continue;
            }
            if let Some((parent, _)) = node.id.rsplit_once('/') {
                if !parent.is_empty() {
                    contains.push((format!("folder:{parent}"), node.id.clone()));
                }
            }
        }
        for (source_id, target_id) in contains {
            if let (Some(&source), Some(&target)) = (
                index.get(&source_id.to_lowercase()),
                index.get(&target_id.to_lowercase()),
            ) {
                edges.push(ModelEdge {
                    source,
                    target,
                    kind: EDGE_KIND_CONTAINS,
                });
            }
        }
    }
    let topic_groups = query_topic_groups(conn, vault_id)?;
    let topic_count = topic_groups.len();
    let hidden_topic_count = if include_topics { 0 } else { topic_count };
    if include_topics {
        // Topic note references use stored absolute vault paths; resolve them
        // to the note node ids through the vault root.
        let root_key = crate::vault_tree::vault_root_key(root);
        for group in topic_groups {
            let mut resolved: Vec<u32> = Vec::new();
            let mut listed: HashSet<u32> = HashSet::new();
            for note_path in &group.note_ids {
                let Some(rel) = crate::vault_tree::relative_slashes(root, Path::new(note_path))
                    .or_else(|| {
                        crate::vault_tree::relative_slashes_from_key(&root_key, note_path)
                    })
                else {
                    continue;
                };
                if let Some(&idx) = index.get(&rel.to_lowercase()) {
                    if nodes[idx as usize].kind == NODE_KIND_NOTE
                        && nodes[idx as usize].exists
                        && listed.insert(idx)
                    {
                        resolved.push(idx);
                    }
                }
            }
            if resolved.is_empty() {
                continue;
            }
            let topic_idx = nodes.len() as u32;
            index.insert(group.id.to_lowercase(), topic_idx);
            nodes.push(ModelNode {
                id: group.id.clone(),
                title: group.title.clone(),
                exists: true,
                kind: NODE_KIND_TOPIC,
                folder_path: None,
                tag: Some(group.tag.clone()),
                degree: 0,
            });
            for note_idx in resolved {
                edges.push(ModelEdge {
                    source: topic_idx,
                    target: note_idx,
                    kind: EDGE_KIND_TOPIC,
                });
                nodes[topic_idx as usize].degree += 1;
                nodes[note_idx as usize].degree += 1;
            }
        }
    }
    edges.sort_by_key(|edge| (edge.source, edge.target, edge.kind));
    Ok(GraphModel {
        version,
        nodes,
        edges,
        hidden_topic_count,
    })
}

// ---------------------------------------------------------------------------
// Binary encoding
// ---------------------------------------------------------------------------

fn encode_graph_binary(model: &GraphModel) -> Vec<u8> {
    let node_count = model.nodes.len() as u32;
    let edge_count = model.edges.len() as u32;
    let (domain, domain_hash) = compute_domains(&model.nodes, &model.edges);
    let domain_count = domain_hash.len() as u32;
    let align4 = |value: usize| (value + 3) / 4 * 4;
    let edge_source_off = 32usize;
    let edge_target_off = align4(edge_source_off + edge_count as usize * 4);
    let degree_off = align4(edge_target_off + edge_count as usize * 4);
    let domain_off = align4(degree_off + node_count as usize * 4);
    let domain_hash_off = align4(domain_off + node_count as usize * 4);
    let edge_kind_off = align4(domain_hash_off + domain_count as usize * 4);
    let node_kind_off = align4(edge_kind_off + edge_count as usize);
    let total = align4(node_kind_off + node_count as usize);
    let mut out = vec![0u8; total];
    out[0..4].copy_from_slice(b"PRG1");
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    out[8..16].copy_from_slice(&model.version.to_le_bytes());
    out[16..20].copy_from_slice(&node_count.to_le_bytes());
    out[20..24].copy_from_slice(&edge_count.to_le_bytes());
    out[24..28].copy_from_slice(&domain_count.to_le_bytes());
    out[28..32].copy_from_slice(&0u32.to_le_bytes());
    for (i, edge) in model.edges.iter().enumerate() {
        let source_off = edge_source_off + i * 4;
        out[source_off..source_off + 4].copy_from_slice(&edge.source.to_le_bytes());
        let target_off = edge_target_off + i * 4;
        out[target_off..target_off + 4].copy_from_slice(&edge.target.to_le_bytes());
        out[edge_kind_off + i] = edge.kind;
    }
    for (i, node) in model.nodes.iter().enumerate() {
        let degree_pos = degree_off + i * 4;
        out[degree_pos..degree_pos + 4].copy_from_slice(&node.degree.to_le_bytes());
        let domain_pos = domain_off + i * 4;
        out[domain_pos..domain_pos + 4]
            .copy_from_slice(&domain.get(i).copied().unwrap_or(0).to_le_bytes());
        out[node_kind_off + i] = node.kind;
    }
    for (i, hash) in domain_hash.iter().enumerate() {
        let hash_pos = domain_hash_off + i * 4;
        out[hash_pos..hash_pos + 4].copy_from_slice(&hash.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Graph binary lookup cache
// ---------------------------------------------------------------------------

struct CachedNode {
    id: Box<str>,
    /// `None` when the title is the file name of `id`.
    title: Option<Box<str>>,
    kind: u8,
    exists: bool,
    degree: u32,
}

impl CachedNode {
    fn from_model(node: ModelNode) -> Self {
        let title = (node.title != default_title(&node.id)).then(|| node.title.into());
        Self {
            id: node.id.into(),
            title,
            kind: node.kind,
            exists: node.exists,
            degree: node.degree,
        }
    }

    fn title(&self) -> String {
        match &self.title {
            Some(title) => title.to_string(),
            None => default_title(&self.id).to_string(),
        }
    }
}

fn default_title(id: &str) -> &str {
    let name = id.rsplit('/').next().unwrap_or(id);
    name.strip_suffix(".md").unwrap_or(name)
}

/// Node table of the last binary graph sent to the UI. Only one is kept: a
/// lookup for any other vault, version or layer set is stale.
struct GraphBinaryCache {
    vault_id: String,
    root_key: String,
    graph_version: u64,
    include_folders: bool,
    include_topics: bool,
    nodes: Arc<Vec<CachedNode>>,
}

fn graph_cache() -> &'static Mutex<Option<GraphBinaryCache>> {
    static CACHE: OnceLock<Mutex<Option<GraphBinaryCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn kind_name(kind: u8) -> &'static str {
    match kind {
        NODE_KIND_NOTE => "note",
        NODE_KIND_FOLDER => "folder",
        NODE_KIND_TOPIC => "topic",
        _ => "missing",
    }
}

fn node_abs_path(root: &Path, node: &CachedNode) -> String {
    if node.kind == NODE_KIND_NOTE || node.kind == NODE_KIND_FOLDER {
        let rel = if node.kind == NODE_KIND_FOLDER {
            node.id.strip_prefix("folder:").unwrap_or(&node.id)
        } else {
            &node.id
        };
        crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    } else {
        node.id.to_string()
    }
}

fn root_key_of(root: &Path) -> String {
    crate::vault_tree::vault_root_key(root)
}

/// The node table for a versioned request, or `None` when it is stale.
fn lookup_cache(
    vault_id: &str,
    root: &Path,
    graph_version: u64,
    current_version: u64,
    include_folders: bool,
    include_topics: bool,
) -> Option<Arc<Vec<CachedNode>>> {
    if graph_version != current_version {
        return None;
    }
    let guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .filter(|cache| {
            cache.vault_id == vault_id
                && cache.root_key == root_key_of(root)
                && cache.graph_version == graph_version
                && cache.include_folders == include_folders
                && cache.include_topics == include_topics
        })
        .map(|cache| cache.nodes.clone())
}

fn normalize_lookup_id(root: &Path, raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let lower = trimmed.to_lowercase();
    if lower.starts_with("folder:") {
        return format!(
            "folder:{}",
            lower["folder:".len()..].trim_matches('/')
        );
    }
    if lower.starts_with("topic:") {
        let tag = lower["topic:".len()..].trim_start_matches('@').trim();
        return format!("topic:{tag}");
    }
    if let Some(rel) = crate::vault_tree::relative_slashes(root, Path::new(&trimmed))
        .or_else(|| crate::vault_tree::relative_slashes(root, Path::new(raw)))
    {
        return rel.trim_matches('/').to_lowercase();
    }
    lower.trim_matches('/').to_string()
}

fn strip_md_lower(value: &str) -> String {
    value.strip_suffix(".md").unwrap_or(value).to_string()
}

fn lookup_keys_for(raw: &str, root: &Path) -> Vec<String> {
    let normalized = normalize_lookup_id(root, raw);
    let mut keys = vec![normalized.clone()];
    if !normalized.starts_with("folder:") && !normalized.starts_with("topic:") {
        keys.push(strip_md_lower(&normalized));
    }
    keys
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

pub fn get_graph_neighborhood_impl(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    active_note_path: Option<String>,
    focus_id: Option<String>,
    max_nodes: Option<usize>,
    include_topics: Option<bool>,
) -> Result<GraphNeighborhoodPayload, String> {
    let include_topics = include_topics.unwrap_or(false);
    let max_nodes = max_nodes.unwrap_or(2500).clamp(1, 2500);
    let router_idle = router.is_none_or(|router| router.active_relocations().is_empty());
    if router_idle && crate::resolver::graph_edge_rows(conn, vault_id).is_some() {
        if has_more_notes_than(conn, vault_id, max_nodes)? {
            return neighborhood_from_edges(
                conn,
                vault_id,
                root,
                active_note_path.as_deref(),
                focus_id.as_deref(),
                max_nodes,
                include_topics,
            );
        }
    }
    let model = build_graph_model(conn, vault_id, root, router, false, include_topics)?;
    let total_nodes = model.nodes.len();
    let total_links = model.edges.len();
    let hidden_topic_count = model.hidden_topic_count;
    let mut nodes_by_key: HashMap<String, usize> = HashMap::new();
    for (i, node) in model.nodes.iter().enumerate() {
        nodes_by_key.insert(node.id.to_lowercase(), i);
    }
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); model.nodes.len()];
    for edge in &model.edges {
        let a = edge.source as usize;
        let b = edge.target as usize;
        if a == b || a >= model.nodes.len() || b >= model.nodes.len() {
            continue;
        }
        adjacency[a].push(b);
        adjacency[b].push(a);
    }
    let mut selected: Vec<usize> = Vec::new();
    let mut selected_set: HashSet<usize> = HashSet::new();
    let mut queue: Vec<(usize, usize)> = Vec::new();
    let add_seed = |idx: usize,
                        depth: usize,
                        selected: &mut Vec<usize>,
                        selected_set: &mut HashSet<usize>,
                        queue: &mut Vec<(usize, usize)>| {
        if selected.len() >= max_nodes || selected_set.contains(&idx) {
            return;
        }
        selected_set.insert(idx);
        selected.push(idx);
        queue.push((idx, depth));
    };
    if let Some(active) = active_note_path.as_deref() {
        let relative = crate::vault_tree::relative_slashes(root, Path::new(active))
            .or_else(|| {
                let raw = active.trim().replace('\\', "/");
                let lower = raw.to_lowercase();
                let root_text = crate::path_util::path_id(root).replace('\\', "/").to_lowercase();
                let prefix = format!("{}/", root_text.trim_end_matches('/'));
                if lower.starts_with(&prefix) {
                    Some(raw[prefix.len()..].to_string())
                } else {
                    (!Path::new(&raw).is_absolute()).then_some(raw.trim_matches('/').to_string())
                }
            });
        if let Some(relative) = relative {
            let lower = relative.trim_matches('/').to_lowercase();
            if let Some(&idx) = nodes_by_key
                .get(&lower)
                .or_else(|| nodes_by_key.get(&strip_md_lower(&lower)))
            {
                add_seed(idx, 0, &mut selected, &mut selected_set, &mut queue);
            }
        }
    }
    if let Some(focus) = focus_id.as_deref() {
        for key in lookup_keys_for(focus, root) {
            if let Some(&idx) = nodes_by_key.get(&key) {
                add_seed(idx, 0, &mut selected, &mut selected_set, &mut queue);
                break;
            }
        }
    }
    let mut cursor = 0usize;
    while cursor < queue.len() && selected.len() < max_nodes {
        let (idx, depth) = queue[cursor];
        cursor += 1;
        if depth >= 2 {
            continue;
        }
        let mut neighbors = adjacency[idx].clone();
        neighbors.sort_by(|&a, &b| {
            model.nodes[b]
                .degree
                .cmp(&model.nodes[a].degree)
                .then_with(|| model.nodes[a].id.cmp(&model.nodes[b].id))
        });
        for neighbor in neighbors {
            if selected.len() >= max_nodes {
                break;
            }
            add_seed(
                neighbor,
                depth + 1,
                &mut selected,
                &mut selected_set,
                &mut queue,
            );
        }
    }
    if selected.len() < max_nodes {
        let mut by_degree: Vec<usize> = (0..model.nodes.len()).collect();
        by_degree.sort_by(|&a, &b| {
            model.nodes[b]
                .degree
                .cmp(&model.nodes[a].degree)
                .then_with(|| model.nodes[a].id.cmp(&model.nodes[b].id))
        });
        for idx in by_degree {
            if selected.len() >= max_nodes {
                break;
            }
            if selected_set.contains(&idx) {
                continue;
            }
            selected_set.insert(idx);
            selected.push(idx);
            queue.push((idx, 2));
        }
    }
    let truncated = total_nodes > max_nodes;
    let hidden_topics = if include_topics {
        model
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, node)| node.kind == NODE_KIND_TOPIC && !selected_set.contains(i))
            .count()
    } else {
        hidden_topic_count
    };
    let mut order_by_model: Vec<usize> = selected.clone();
    order_by_model.sort_unstable();
    let mut model_to_output: HashMap<usize, usize> = HashMap::new();
    let mut nodes: Vec<GraphNodeMeta> = Vec::with_capacity(selected.len());
    for (out_idx, model_idx) in order_by_model.iter().enumerate() {
        model_to_output.insert(*model_idx, out_idx);
        let node = &model.nodes[*model_idx];
        nodes.push(GraphNodeMeta {
            id: node.id.clone(),
            title: node.title.clone(),
            exists: node.exists,
            links_count: Some(node.degree as usize),
        });
    }
    let mut links: Vec<GraphLinkMeta> = Vec::new();
    for edge in &model.edges {
        if let (Some(&source), Some(&target)) = (
            model_to_output.get(&(edge.source as usize)),
            model_to_output.get(&(edge.target as usize)),
        ) {
            links.push(GraphLinkMeta {
                source: nodes[source].id.clone(),
                target: nodes[target].id.clone(),
            });
        }
    }
    Ok(GraphNeighborhoodPayload {
        version: model.version,
        total_nodes,
        total_links,
        truncated,
        hidden_topics,
        nodes,
        links,
    })
}

pub(crate) fn graph_binary_bytes(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    include_folders: bool,
    include_topics: bool,
) -> Result<Vec<u8>, String> {
    let model = build_graph_model(conn, vault_id, root, router, include_folders, include_topics)?;
    let bytes = encode_graph_binary(&model);
    let version = model.version;
    drop(model.edges);
    let nodes = Arc::new(model.nodes.into_iter().map(CachedNode::from_model).collect());
    *graph_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(GraphBinaryCache {
        vault_id: vault_id.to_string(),
        root_key: root_key_of(root),
        graph_version: version,
        include_folders,
        include_topics,
        nodes,
    });
    Ok(bytes)
}

pub(crate) fn graph_nodes_page(
    vault_id: &str,
    root: &Path,
    graph_version: u64,
    current_version: u64,
    indices: Vec<u32>,
    include_folders: bool,
    include_topics: bool,
) -> Result<GraphNodesPage, String> {
    if indices.len() > 2000 {
        return Err(format!(
            "LIMIT: get_graph_nodes accepts at most 2000 indices (got {})",
            indices.len()
        ));
    }
    let Some(nodes) = lookup_cache(
        vault_id,
        root,
        graph_version,
        current_version,
        include_folders,
        include_topics,
    ) else {
        return Ok(GraphNodesPage {
            stale: true,
            items: Vec::new(),
        });
    };
    let mut items = Vec::new();
    for index in indices {
        let Some(node) = nodes.get(index as usize) else {
            continue;
        };
        items.push(GraphNodeRecord {
            index,
            id: node.id.to_string(),
            path: node_abs_path(root, node),
            title: node.title(),
            kind: kind_name(node.kind).to_string(),
            exists: node.exists,
            links_count: node.degree as usize,
        });
    }
    Ok(GraphNodesPage {
        stale: false,
        items,
    })
}

pub(crate) fn find_graph_nodes_page(
    vault_id: &str,
    root: &Path,
    graph_version: u64,
    current_version: u64,
    ids: Vec<String>,
    include_folders: bool,
    include_topics: bool,
) -> Result<GraphNodeMatchesPage, String> {
    if ids.len() > 5000 {
        return Err(format!(
            "LIMIT: find_graph_nodes accepts at most 5000 ids (got {})",
            ids.len()
        ));
    }
    let Some(nodes) = lookup_cache(
        vault_id,
        root,
        graph_version,
        current_version,
        include_folders,
        include_topics,
    ) else {
        return Ok(GraphNodeMatchesPage {
            stale: true,
            items: Vec::new(),
        });
    };
    Ok(GraphNodeMatchesPage {
        stale: false,
        items: match_nodes(&nodes, &ids, root).0,
    })
}

/// Looks the requested ids up in one pass over the node table. For each id the
/// exact key wins over the key without `.md`, and the first node wins. Also
/// returns how many nodes were read.
fn match_nodes(nodes: &[CachedNode], ids: &[String], root: &Path) -> (Vec<GraphNodeMatch>, usize) {
    let requests: Vec<Vec<String>> = ids.iter().map(|raw| lookup_keys_for(raw, root)).collect();
    let mut found: HashMap<&str, Option<u32>> = requests
        .iter()
        .flatten()
        .map(|key| (key.as_str(), None))
        .collect();
    // The scan can stop once every first choice is known.
    let first: HashSet<&str> = requests.iter().map(|keys| keys[0].as_str()).collect();
    let mut missing = first.len();
    let mut scanned = 0usize;
    for (i, node) in nodes.iter().enumerate() {
        if missing == 0 {
            break;
        }
        scanned += 1;
        let key = node.id.to_lowercase();
        let bare = (node.kind == NODE_KIND_NOTE)
            .then(|| key.strip_suffix(".md"))
            .flatten();
        for key in [Some(key.as_str()), bare].into_iter().flatten() {
            if let Some(slot @ None) = found.get_mut(key) {
                *slot = Some(i as u32);
                if first.contains(key) {
                    missing -= 1;
                }
            }
        }
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let items = requests
        .iter()
        .filter_map(|keys| keys.iter().find_map(|key| found[key.as_str()]))
        .filter(|index| seen.insert(*index))
        .map(|index| GraphNodeMatch {
            id: nodes[index as usize].id.to_string(),
            index,
        })
        .collect();
    (items, scanned)
}

// ---------------------------------------------------------------------------
// Neighbourhood of a large vault, read from the resolved edge cache
// ---------------------------------------------------------------------------

const NEIGHBORS_SQL: &str = "SELECT x.node, COALESCE(d.degree,0) AS deg FROM (
        SELECT target AS node FROM resolved_graph_edges WHERE source=?1
        UNION
        SELECT source FROM resolved_graph_edges WHERE target=?1 AND source>=?2 AND source<?3
     ) x LEFT JOIN graph_node_degree d ON d.vault_id=?4 AND d.note_id=x.node
     ORDER BY deg DESC, x.node LIMIT ?5";
const TOP_DEGREE_SQL: &str = "SELECT note_id FROM graph_node_degree
     WHERE vault_id=?1 ORDER BY degree DESC LIMIT ?2";
const NOTE_TITLE_SQL: &str =
    "SELECT title FROM knowledge_notes WHERE vault_id=?1 AND path=?2 AND deleted=0";
/// Above this many directed edges, a link and its reverse count twice in
/// `totalLinks` rather than being paired up.
const EXACT_LINK_TOTAL: i64 = 200_000;
const FIND_NOTE_SQL: &str = "SELECT path FROM knowledge_notes
     WHERE vault_id=?1 AND deleted=0 AND path=?2 COLLATE NOCASE";

/// Reads ahead the links to `node` and the degrees of the notes they come
/// from: for a much linked note, thousands of rows spread over the file, which
/// ordering its neighbours would read one at a time.
fn read_ahead_sources(conn: &Connection, vault_id: &str, node: &str) -> Result<(), String> {
    let rowids: Vec<i64> = conn
        .prepare_cached("SELECT rowid FROM resolved_graph_edges WHERE target=?1")
        .and_then(|mut stmt| stmt.query_map([node], |r| r.get(0))?.collect())
        .map_err(|e| e.to_string())?;
    crate::knowledge::search::read_ahead(conn, &rowids, |c, rowids| {
        let mut edge = c.prepare("SELECT source FROM resolved_graph_edges WHERE rowid=?1")?;
        let mut degree =
            c.prepare("SELECT degree FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2")?;
        for rowid in rowids {
            let source: Option<String> = edge.query_row([rowid], |r| r.get(0)).optional()?;
            if let Some(source) = source {
                degree
                    .query_row(params![vault_id, source], |_| Ok(()))
                    .optional()?;
            }
        }
        Ok(())
    });
    Ok(())
}

/// Whether the vault has more than `limit` notes, reading at most that many.
fn has_more_notes_than(conn: &Connection, vault_id: &str, limit: usize) -> Result<bool, String> {
    conn.query_row(
        "SELECT count(*) FROM (SELECT 1 FROM knowledge_notes
         WHERE vault_id=?1 AND deleted=0 LIMIT ?2)",
        params![vault_id, limit as i64 + 1],
        |r| r.get::<_, i64>(0),
    )
    .map(|count| count as usize > limit)
    .map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
struct VaultTotals {
    notes: usize,
    ghosts: usize,
    links: usize,
    topics: usize,
}

/// Whole-vault counts for the neighbourhood header. Counting reads every note,
/// edge and tag row, seconds in a million-note vault, so the values are kept in
/// the database and reused for up to a minute while the vault keeps changing,
/// and for up to a day while it does not. Older ones are still returned at
/// once and counted again beside the caller.
fn vault_totals(conn: &Connection, vault_id: &str, root: &Path) -> Result<VaultTotals, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let revision = vault_revision(conn, vault_id).map_err(error)?;
    let path = conn.path().unwrap_or_default().to_string();
    let key = format!("{path}|{vault_id}");
    let remember = |seen: i64, totals: VaultTotals| {
        totals_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), (seen, Instant::now(), totals));
    };
    if let Some((seen, at, totals)) = totals_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        if *seen == revision || at.elapsed().as_secs() < TOTALS_REUSE_SECS {
            return Ok(*totals);
        }
    }
    match stored_totals(conn, vault_id).map_err(error)? {
        Some((seen, age, totals))
            if age < TOTALS_REUSE_SECS as i64
                || (seen == revision && age < TOTALS_STORED_SECS) =>
        {
            remember(seen, totals);
            Ok(totals)
        }
        // A database without a file cannot be opened a second time.
        Some((seen, _, totals)) if !path.is_empty() => {
            // Never as the current revision, or a count that fails would leave
            // these in use for as long as the app runs.
            remember(if seen == revision { NO_REVISION } else { seen }, totals);
            count_beside(path, vault_id.to_string(), root.to_path_buf());
            Ok(totals)
        }
        _ => {
            let totals = count_totals(conn, vault_id, root)?;
            store_totals(conn, vault_id, revision, totals);
            remember(revision, totals);
            Ok(totals)
        }
    }
}

/// Counts the totals of a vault that has none stored, so that the first view of
/// its graph does not have to.
pub(crate) fn keep_vault_totals(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<(), String> {
    if stored_totals(conn, vault_id)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        let revision = vault_revision(conn, vault_id).map_err(|e| e.to_string())?;
        let totals = count_totals(conn, vault_id, root)?;
        store_totals(conn, vault_id, revision, totals);
    }
    Ok(())
}

/// Counts the totals now, whatever is stored or remembered.
pub(crate) fn recount_vault_totals(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
) -> Result<(), String> {
    let revision = vault_revision(conn, vault_id).map_err(|e| e.to_string())?;
    let totals = count_totals(conn, vault_id, root)?;
    store_totals(conn, vault_id, revision, totals);
    let key = format!("{}|{vault_id}", conn.path().unwrap_or_default());
    totals_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (revision, Instant::now(), totals));
    Ok(())
}

const TOTALS_REUSE_SECS: u64 = 60;
/// Stored totals older than this are counted again even at their own revision,
/// so that a wrong count does not last.
const TOTALS_STORED_SECS: i64 = 24 * 60 * 60;
/// Matches no revision of a vault.
const NO_REVISION: i64 = -1;
const TOTALS_TASK: &str = "graph_totals";

type TotalsCache = Mutex<HashMap<String, (i64, Instant, VaultTotals)>>;

fn totals_cache() -> &'static TotalsCache {
    static CACHE: OnceLock<TotalsCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn vault_revision(conn: &Connection, vault_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT revision FROM knowledge_vaults WHERE id=?1",
        [vault_id],
        |r| r.get(0),
    )
}

/// The stored totals with the revision they were counted at and their age.
fn stored_totals(
    conn: &Connection,
    vault_id: &str,
) -> rusqlite::Result<Option<(i64, i64, VaultTotals)>> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT cursor, unixepoch()-updated_at FROM maintenance_state
             WHERE vault_id=?1 AND task=?2",
            params![vault_id, TOTALS_TASK],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(text, age)| {
        let mut parts = text.split('|').map(str::parse::<i64>);
        let mut next = || parts.next()?.ok();
        let revision = next()?;
        let totals = VaultTotals {
            notes: next()? as usize,
            ghosts: next()? as usize,
            links: next()? as usize,
            topics: next()? as usize,
        };
        Some((revision, age, totals))
    }))
}

/// Keeps counted totals. Another writer holding the database only means they
/// are counted again later.
fn store_totals(conn: &Connection, vault_id: &str, revision: i64, totals: VaultTotals) {
    let VaultTotals {
        notes,
        ghosts,
        links,
        topics,
    } = totals;
    let text = format!("{revision}|{notes}|{ghosts}|{links}|{topics}");
    if let Err(error) = conn.execute(
        "INSERT INTO maintenance_state(vault_id,task,state,cursor,updated_at)
         VALUES(?1,?2,'done',?3,unixepoch())
         ON CONFLICT(vault_id,task) DO UPDATE SET
            cursor=excluded.cursor, updated_at=excluded.updated_at",
        params![vault_id, TOTALS_TASK, text],
    ) {
        log::debug!("graph totals not stored: {error}");
    }
}

/// Vaults whose totals are being counted beside their readers.
fn counting() -> &'static Mutex<HashSet<String>> {
    static COUNTING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    COUNTING.get_or_init(Default::default)
}

/// Counts the totals again on a connection of its own, one count per vault at
/// a time.
fn count_beside(path: String, vault_id: String, root: std::path::PathBuf) {
    let counting = counting();
    let key = format!("{path}|{vault_id}");
    if !counting
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return;
    }
    std::thread::spawn(move || {
        let counted = (|| -> Result<(), String> {
            let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|e| e.to_string())?;
            let revision = vault_revision(&conn, &vault_id).map_err(|e| e.to_string())?;
            let totals = count_totals(&conn, &vault_id, &root)?;
            store_totals(&conn, &vault_id, revision, totals);
            totals_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key.clone(), (revision, Instant::now(), totals));
            Ok(())
        })();
        if let Err(error) = counted {
            log::warn!("graph totals: {error}");
        }
        counting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    });
}

fn count_totals(conn: &Connection, vault_id: &str, root: &Path) -> Result<VaultTotals, String> {
    let error = |e: rusqlite::Error| e.to_string();
    let range = crate::resolver::vault_path_range(root);
    let count = |sql: &str, params: &[&dyn rusqlite::ToSql]| {
        conn.query_row(sql, params, |r| r.get::<_, i64>(0))
            .map_err(error)
    };
    let notes = count(
        "SELECT count(*) FROM knowledge_notes WHERE vault_id=?1 AND deleted=0",
        &[&vault_id],
    )?;
    let ghosts = count(
        "SELECT count(*) FROM (SELECT DISTINCT target FROM resolved_graph_edges
         WHERE source>=?1 AND source<?2 AND (target<?1 OR target>=?2))",
        &[&range.0, &range.1],
    )?;
    let mut links = count(
        "SELECT count(*) FROM resolved_graph_edges WHERE source>=?1 AND source<?2",
        &[&range.0, &range.1],
    )?;
    if links <= EXACT_LINK_TOTAL {
        links -= count(
            "SELECT count(*) FROM resolved_graph_edges e
             WHERE e.source>=?1 AND e.source<?2 AND e.source>e.target
               AND EXISTS(SELECT 1 FROM resolved_graph_edges r
                          WHERE r.source=e.target AND r.target=e.source)",
            &[&range.0, &range.1],
        )?;
    }
    let topics = if crate::knowledge::table_exists(conn, "tags") {
        count(
            "SELECT count(DISTINCT lower(trim(ltrim(t.tag_name,'@# '))))
             FROM tags t JOIN knowledge_notes n ON n.path=t.note_id
             WHERE n.vault_id=?1 AND n.deleted=0",
            &[&vault_id],
        )?
    } else {
        0
    };
    let totals = VaultTotals {
        notes: notes as usize,
        ghosts: ghosts as usize,
        links: links as usize,
        topics: topics as usize,
    };
    Ok(totals)
}

struct Picked {
    /// Stored edge endpoint (note path or missing target) or `topic:<tag>`.
    key: String,
    meta: GraphNodeMeta,
    kind: u8,
}

#[allow(clippy::too_many_arguments)]
fn neighborhood_from_edges(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    active_note_path: Option<&str>,
    focus_id: Option<&str>,
    max_nodes: usize,
    include_topics: bool,
) -> Result<GraphNeighborhoodPayload, String> {
    let range = crate::resolver::vault_path_range(root);
    let in_vault = |key: &str| key >= range.0.as_str() && key < range.1.as_str();
    let error = |e: rusqlite::Error| e.to_string();
    let version = crate::db::current_graph_version(Some(conn));
    let root_key = crate::vault_tree::vault_root_key(root);

    let mut lap = crate::engine::laps::Lap::start();
    let VaultTotals {
        notes,
        ghosts,
        links: total_links,
        topics,
    } = vault_totals(conn, vault_id, root)?;
    lap.mark("totals");

    let mut degree_of = conn
        .prepare("SELECT degree FROM graph_node_degree WHERE vault_id=?1 AND note_id=?2")
        .map_err(error)?;
    let mut title_of = conn.prepare(NOTE_TITLE_SQL).map_err(error)?;
    // Leave room for topic hubs among the selected notes.
    let note_cap = if include_topics {
        max_nodes - (max_nodes / 10).min(topics)
    } else {
        max_nodes
    };
    let mut picked: Vec<Picked> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // Adds a node when it still exists; returns whether it was new.
    let mut add = |key: String,
                   picked: &mut Vec<Picked>,
                   seen: &mut HashSet<String>|
     -> Result<bool, String> {
        if picked.len() >= note_cap || seen.contains(&key) {
            return Ok(false);
        }
        let degree: i64 = degree_of
            .query_row(params![vault_id, key], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        let (id, title, exists) = if in_vault(&key) {
            let Some(title) = title_of
                .query_row(params![vault_id, key], |r| r.get::<_, String>(0))
                .optional()
                .map_err(|e| e.to_string())?
            else {
                return Ok(false);
            };
            let Some(id) = crate::vault_tree::relative_slashes(root, Path::new(&key))
                .or_else(|| crate::vault_tree::relative_slashes_from_key(&root_key, &key))
            else {
                return Ok(false);
            };
            (id, title, true)
        } else if degree > 0 {
            (key.clone(), key.clone(), false)
        } else {
            return Ok(false);
        };
        seen.insert(key.clone());
        picked.push(Picked {
            key,
            kind: if exists {
                NODE_KIND_NOTE
            } else {
                NODE_KIND_MISSING
            },
            meta: GraphNodeMeta {
                id,
                title,
                exists,
                links_count: Some(degree as usize),
            },
        });
        Ok(true)
    };

    // Seeds: the active note and the focused hub.
    let mut find_note = conn
        .prepare(FIND_NOTE_SQL)
        .map_err(error)?;
    for seed in [active_note_path, focus_id].into_iter().flatten() {
        let relative = crate::vault_tree::relative_slashes(root, Path::new(seed))
            .unwrap_or_else(|| seed.trim().replace('\\', "/").trim_matches('/').to_string());
        for candidate in [relative.clone(), format!("{relative}.md")] {
            let path = crate::path_util::path_id(
                &root.join(candidate.replace('/', std::path::MAIN_SEPARATOR_STR)),
            );
            if let Some(found) = find_note
                .query_row(params![vault_id, path], |r| r.get::<_, String>(0))
                .optional()
                .map_err(error)?
            {
                add(found, &mut picked, &mut seen)?;
                break;
            }
        }
    }

    let mut neighbors = conn.prepare(NEIGHBORS_SQL).map_err(error)?;
    let mut frontier: Vec<String> = picked.iter().map(|node| node.key.clone()).collect();
    for _depth in 0..2 {
        let mut next = Vec::new();
        for node in frontier {
            if picked.len() >= note_cap {
                break;
            }
            read_ahead_sources(conn, vault_id, &node)?;
            let found = neighbors
                .query_map(
                    params![node, range.0, range.1, vault_id, max_nodes as i64],
                    |r| r.get::<_, String>(0),
                )
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            for key in found {
                if add(key.clone(), &mut picked, &mut seen)? {
                    next.push(key);
                }
            }
        }
        frontier = next;
    }

    // Fill with the highest-degree notes, then with unlinked ones.
    if picked.len() < note_cap {
        let mut top = conn.prepare(TOP_DEGREE_SQL).map_err(error)?;
        let keys = top
            .query_map(params![vault_id, (max_nodes * 2) as i64], |r| {
                r.get::<_, String>(0)
            })
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        for key in keys {
            add(key, &mut picked, &mut seen)?;
        }
    }
    if picked.len() < note_cap {
        let mut rest = conn
            .prepare(
                "SELECT path FROM knowledge_notes
                 WHERE vault_id=?1 AND deleted=0 ORDER BY path LIMIT ?2",
            )
            .map_err(error)?;
        let keys = rest
            .query_map(params![vault_id, (max_nodes * 2) as i64], |r| {
                r.get::<_, String>(0)
            })
            .map_err(error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(error)?;
        for key in keys {
            add(key, &mut picked, &mut seen)?;
        }
    }

    lap.mark("nodes");
    // Links among the selected notes, each pair once.
    let index: HashMap<String, usize> = picked
        .iter()
        .enumerate()
        .map(|(i, node)| (node.key.clone(), i))
        .collect();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut paired: HashSet<(usize, usize)> = HashSet::new();
    let mut targets = conn
        .prepare("SELECT target FROM resolved_graph_edges WHERE source=?1")
        .map_err(error)?;
    for (source, node) in picked.iter().enumerate() {
        if node.kind != NODE_KIND_NOTE {
            continue;
        }
        let rows = targets
            .query_map([&node.key], |r| r.get::<_, String>(0))
            .map_err(error)?;
        for target in rows {
            if let Some(&target) = index.get(&target.map_err(error)?) {
                if source != target && paired.insert((source.min(target), source.max(target))) {
                    pairs.push((source, target));
                }
            }
        }
    }

    let mut topic_nodes = 0usize;
    if include_topics && topics > 0 {
        let mut tags = conn
            .prepare("SELECT tag_name FROM tags WHERE note_id=?1")
            .map_err(error)?;
        // Lowercase tag -> (display, selected notes carrying it).
        let mut groups: HashMap<String, (String, Vec<usize>)> = HashMap::new();
        for (i, node) in picked.iter().enumerate() {
            if node.kind != NODE_KIND_NOTE {
                continue;
            }
            let rows = tags
                .query_map([&node.key], |r| r.get::<_, String>(0))
                .map_err(error)?;
            for row in rows {
                let Some(display) = crate::db::normalize_tag(&row.map_err(error)?) else {
                    continue;
                };
                let group = groups
                    .entry(display.to_lowercase())
                    .or_insert_with(|| (display, Vec::new()));
                if group.1.last() != Some(&i) {
                    group.1.push(i);
                }
            }
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_by(|a, b| b.1 .1.len().cmp(&a.1 .1.len()).then_with(|| a.0.cmp(&b.0)));
        for (tag, (display, members)) in groups.into_iter().take(max_nodes - picked.len()) {
            let topic = picked.len();
            pairs.extend(members.iter().map(|&note| (topic, note)));
            picked.push(Picked {
                key: format!("topic:{tag}"),
                kind: NODE_KIND_TOPIC,
                meta: GraphNodeMeta {
                    id: format!("topic:{tag}"),
                    title: format!("@{display}"),
                    exists: true,
                    links_count: Some(members.len()),
                },
            });
            topic_nodes += 1;
        }
    }

    let links = pairs
        .iter()
        .map(|&(source, target)| GraphLinkMeta {
            source: picked[source].meta.id.clone(),
            target: picked[target].meta.id.clone(),
        })
        .collect();
    Ok(GraphNeighborhoodPayload {
        version,
        total_nodes: notes + ghosts + if include_topics { topics } else { 0 },
        total_links,
        truncated: true,
        hidden_topics: topics - topic_nodes.min(topics),
        nodes: picked.into_iter().map(|node| node.meta).collect(),
        links,
    })
}

#[tauri::command]
pub async fn get_graph_neighborhood(
    app: tauri::AppHandle,
    active_note_path: Option<String>,
    focus_id: Option<String>,
    max_nodes: Option<usize>,
    include_topics: Option<bool>,
) -> Result<GraphNeighborhoodPayload, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading the graph".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
        crate::resolver::start_edge_maintenance(&app);
        get_graph_neighborhood_impl(
            &conn,
            &scope.vault_id,
            &scope.root,
            Some(&router),
            active_note_path,
            focus_id,
            max_nodes,
            include_topics,
        )
        .map_err(|e| {
            if e.starts_with("STORAGE_ERROR:") {
                e
            } else {
                format!("STORAGE_ERROR: {e}")
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_graph_binary(
    app: tauri::AppHandle,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading the graph".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
        crate::resolver::start_edge_maintenance(&app);
        let bytes = graph_binary_bytes(
            &conn,
            &scope.vault_id,
            &scope.root,
            Some(&router),
            include_folders.unwrap_or(true),
            include_topics.unwrap_or(false),
        )
        .map_err(|e| {
            if e.starts_with("STORAGE_ERROR:") {
                e
            } else {
                format!("STORAGE_ERROR: {e}")
            }
        })?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_graph_nodes(
    app: tauri::AppHandle,
    graph_version: u64,
    indices: Vec<u32>,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<GraphNodesPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading the graph".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        graph_nodes_page(
            &scope.vault_id,
            &scope.root,
            graph_version,
            crate::db::current_graph_version(Some(&conn)),
            indices,
            include_folders.unwrap_or(true),
            include_topics.unwrap_or(false),
        )
        .map_err(|e| {
            if e.starts_with("STORAGE_ERROR:") || e.starts_with("LIMIT:") {
                e
            } else {
                format!("STORAGE_ERROR: {e}")
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn find_graph_nodes(
    app: tauri::AppHandle,
    graph_version: u64,
    ids: Vec<String>,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<GraphNodeMatchesPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let scope = crate::knowledge::current(&app)
            .map_err(|_| "VAULT_CHANGED: Open a vault before reading the graph".to_string())?;
        let conn = crate::db::read_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        find_graph_nodes_page(
            &scope.vault_id,
            &scope.root,
            graph_version,
            crate::db::current_graph_version(Some(&conn)),
            ids,
            include_folders.unwrap_or(true),
            include_topics.unwrap_or(false),
        )
        .map_err(|e| {
            if e.starts_with("STORAGE_ERROR:") || e.starts_with("LIMIT:") {
                e
            } else {
                format!("STORAGE_ERROR: {e}")
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge;
    use std::path::PathBuf;

    fn fixture() -> (tempfile::TempDir, Connection, String, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let db = crate::db::Database::open(":memory:").unwrap();
        let vault_id = knowledge::vault(&db.conn, &root).unwrap();
        (dir, db.conn, vault_id, root)
    }

    fn add_note(
        conn: &Connection,
        vault_id: &str,
        root: &Path,
        rel: &str,
        content: &str,
        aliases: &[String],
    ) {
        let abs = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&abs, content).unwrap();
        let abs_id = crate::path_util::path_id(&abs);
        let title = Path::new(rel)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        crate::db::upsert_note_with_stat(
            conn,
            &abs_id,
            &title,
            &abs_id,
            aliases,
            None,
            None,
            Some(&crate::vault_tree::parent_rel_of(rel)),
        )
        .unwrap();
        knowledge::sync(conn, vault_id, &abs_id, content).unwrap();
        crate::db::update_links_flat(conn, &abs_id, &crate::db::extract_applied_links(content))
            .unwrap();
    }

    #[test]
    fn binary_layout_and_lookup_round_trip_and_stale_version() {
        let (_dir, conn, vault_id, root) = fixture();
        add_note(&conn, &vault_id, &root, "FolderA/Intro.md", "# Intro\n\n[[FolderB/Methods]] [[FolderA/Missing]]", &[]);
        add_note(&conn, &vault_id, &root, "FolderB/Methods.md", "# Methods\n\nBody", &[]);
        let bytes = graph_binary_bytes(
            &conn,
            &vault_id,
            &root,
            None,
            true,
            false,
        )
        .unwrap();
        let version = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        assert_eq!(&bytes[0..4], b"PRG1");
        let format_version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(format_version, 1);
        let read_u32 = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let node_count = read_u32(16) as usize;
        let edge_count = read_u32(20) as usize;
        let domain_count = read_u32(24) as usize;
        assert!(node_count >= 2);
        assert!(edge_count >= 1);
        assert!(domain_count >= 1);
        let nodes = graph_nodes_page(
            &vault_id,
            &root,
            version,
            version,
            (0..node_count as u32).collect(),
            true,
            false,
        )
        .unwrap();
        assert!(!nodes.stale);
        assert_eq!(nodes.items.len(), node_count);
        let intro_idx = nodes
            .items
            .iter()
            .find(|item| item.id == "FolderA/Intro.md")
            .unwrap()
            .index;
        let methods_idx = nodes
            .items
            .iter()
            .find(|item| item.id == "FolderB/Methods.md")
            .unwrap()
            .index;
        let found = find_graph_nodes_page(
            &vault_id,
            &root,
            version,
            version,
            vec![
                "FolderA/Intro.md".into(),
                crate::path_util::path_id(&root.join("FolderB/Methods.md")),
                "folder:FolderA".into(),
                "FolderA/Missing".into(),
            ],
            true,
            false,
        )
        .unwrap();
        assert!(!found.stale);
        assert_eq!(
            found
                .items
                .iter()
                .find(|item| item.id == "FolderA/Intro.md")
                .unwrap()
                .index,
            intro_idx
        );
        assert_eq!(
            found
                .items
                .iter()
                .find(|item| item.id == "FolderB/Methods.md")
                .unwrap()
                .index,
            methods_idx
        );
        assert!(found
            .items
            .iter()
            .any(|item| item.id == "FolderA/Missing"));
        // Stale graph version.
        let stale = graph_nodes_page(
            &vault_id,
            &root,
            version + 1,
            version,
            vec![0],
            true,
            false,
        )
        .unwrap();
        assert!(stale.stale);
        assert!(stale.items.is_empty());
        // Layer option mismatch is stale (indices are only meaningful together).
        let mismatched = graph_nodes_page(
            &vault_id,
            &root,
            version,
            version,
            vec![0],
            false,
            false,
        )
        .unwrap();
        assert!(mismatched.stale);

        // Mutating the vault advances the graph version.
        add_note(&conn, &vault_id, &root, "FolderC/Extra.md", "# Extra", &[]);
        let after = crate::db::current_graph_version(Some(&conn));
        assert!(after > version);
        let old_lookup = graph_nodes_page(
            &vault_id,
            &root,
            version,
            after,
            vec![0],
            true,
            false,
        )
        .unwrap();
        assert!(old_lookup.stale);
    }

    #[test]
    fn switching_vaults_makes_a_graph_version_stale() {
        let (_dir, conn, vault_a, root_a) = fixture();
        add_note(&conn, &vault_a, &root_a, "Note.md", "# Note", &[]);
        let version = crate::db::current_graph_version(Some(&conn));
        graph_binary_bytes(&conn, &vault_a, &root_a, None, true, false).unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let root_b = std::fs::canonicalize(dir_b.path()).unwrap();
        let vault_b = knowledge::vault(&conn, &root_b).unwrap();
        add_note(&conn, &vault_b, &root_b, "Other.md", "# Other", &[]);
        let stale = graph_nodes_page(
            &vault_b,
            &root_b,
            version,
            version,
            vec![0],
            true,
            false,
        )
        .unwrap();
        assert!(stale.stale, "a version from another vault must not resolve");
    }

    #[test]
    fn neighborhood_mirrors_limits_and_counts_hidden_topics() {
        let (_dir, conn, vault_id, root) = fixture();
        add_note(&conn, &vault_id, &root, "A/Center.md", "[[B/One]] [[B/Two]] [[B/Three]]", &[]);
        for i in 1..=10 {
            add_note(
                &conn,
                &vault_id,
                &root,
                &format!("B/Note{i}.md"),
                "Body",
                &[],
            );
        }
        conn.execute("CREATE TABLE IF NOT EXISTS tags(note_id TEXT, tag_name TEXT)", [])
            .unwrap();
        let center_path = crate::path_util::path_id(&root.join("A/Center.md"));
        conn.execute(
            "INSERT INTO tags(note_id,tag_name) VALUES(?1,'@Biology')",
            [&center_path],
        )
        .unwrap();
        let payload = get_graph_neighborhood_impl(
            &conn,
            &vault_id,
            &root,
            None,
            Some(center_path.clone()),
            None,
            Some(5),
            Some(false),
        )
        .unwrap();
        assert!(payload.truncated);
        assert!(payload.total_nodes > payload.nodes.len());
        assert_eq!(payload.nodes.len(), 5);
        assert_eq!(payload.hidden_topics, 1);
        assert!(payload.nodes.iter().any(|n| n.id == "A/Center.md"));
        assert!(payload.nodes.iter().all(|n| !n.id.starts_with("topic:")));
        let with_topics = get_graph_neighborhood_impl(
            &conn,
            &vault_id,
            &root,
            None,
            Some(center_path),
            None,
            Some(2500),
            Some(true),
        )
        .unwrap();
        assert!(!with_topics.truncated);
        assert_eq!(with_topics.hidden_topics, 0);
        assert!(with_topics
            .nodes
            .iter()
            .any(|node| node.id == "topic:biology"));
        assert_eq!(with_topics.total_nodes, with_topics.nodes.len());
    }

    #[test]
    fn more_than_65535_domains_encode_as_u32() {
        // Build a model directly to stay fast while exercising the u32 domain
        // arrays the binary format guarantees.
        let count = 70_000usize;
        let nodes: Vec<ModelNode> = (0..count)
            .map(|i| ModelNode {
                id: format!("F{}/Note{i}.md", i % 300),
                title: format!("Note {i}"),
                exists: true,
                kind: NODE_KIND_NOTE,
                folder_path: None,
                tag: None,
                degree: 0,
            })
            .collect();
        // Force more than 65,535 distinct domain keys by giving every node a
        // unique top folder in a second model.
        let nodes: Vec<ModelNode> = nodes
            .into_iter()
            .enumerate()
            .map(|(i, mut node)| {
                node.id = format!("D{i:05}/Note.md");
                node.title = format!("n{i}");
                node
            })
            .collect();
        let model = GraphModel {
            version: 7,
            nodes,
            edges: Vec::new(),
            hidden_topic_count: 0,
        };
        let bytes = encode_graph_binary(&model);
        let domain_count = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        assert!(domain_count > 65_535, "{domain_count}");
        // Locate domain array: header + edgeSource(0) + edgeTarget(0) + degree.
        let domain_off = 32 + count * 4;
        let last = u32::from_le_bytes(
            bytes[domain_off + (count - 1) * 4..domain_off + count * 4]
                .try_into()
                .unwrap(),
        );
        assert!(last > 65_535, "domain values must exceed u16: {last}");
    }

    fn ready_edges(conn: &Connection, vault_id: &str, root: &Path) {
        crate::resolver::mark_edge_targets_ready(conn, vault_id);
        crate::resolver::rebuild_resolved_edges(conn, vault_id, root, None, 3).unwrap();
    }

    /// A vault whose edge cache is finished but further behind than a reader
    /// replays itself, with rows left over from a deleted and a moved note.
    /// The link from A to B is in the cache only, so a graph that shows it
    /// was read from there.
    fn behind_fixture() -> (tempfile::TempDir, Connection, String, PathBuf) {
        let (dir, conn, vault_id, root) = fixture();
        add_note(&conn, &vault_id, &root, "Hub.md", "[[A]] [[Gone]] [[Old]] [[Ghost]]", &[]);
        add_note(&conn, &vault_id, &root, "B.md", "x", &[]);
        for name in ["A.md", "Gone.md", "Old.md"] {
            add_note(&conn, &vault_id, &root, name, "[[A]]", &[]);
        }
        ready_edges(&conn, &vault_id, &root);
        let at = |rel: &str| crate::path_util::path_id(&root.join(rel));
        conn.execute(
            "INSERT INTO resolved_graph_edges(source,target) VALUES(?1,?2)",
            [at("A.md"), at("B.md")],
        )
        .unwrap();
        for i in 0..=crate::resolver::INLINE_CHANGES {
            add_note(&conn, &vault_id, &root, &format!("new/{i:04}.md"), "x", &[]);
        }
        for name in ["Gone.md", "Old.md"] {
            std::fs::remove_file(root.join(name)).unwrap();
            knowledge::remove(&conn, &at(name)).unwrap();
            conn.execute("DELETE FROM notes WHERE id=?1", [at(name)]).unwrap();
        }
        add_note(&conn, &vault_id, &root, "moved/Old.md", "[[A]]", &[]);
        (dir, conn, vault_id, root)
    }

    fn model_links(nodes: &[ModelNode], edges: &[ModelEdge]) -> Vec<(String, String)> {
        let mut links: Vec<(String, String)> = edges
            .iter()
            .map(|edge| {
                let mut pair = [
                    nodes[edge.source as usize].id.clone(),
                    nodes[edge.target as usize].id.clone(),
                ];
                pair.sort();
                let [a, b] = pair;
                (a, b)
            })
            .collect();
        links.sort();
        links
    }

    #[test]
    fn once_caught_up_the_graphs_equal_a_full_build() {
        let (_dir, conn, vault_id, root) = behind_fixture();
        let caught_up = || crate::resolver::graph_cache_caught_up(&conn, &vault_id, &root);
        let build = || {
            let model = build_graph_model(&conn, &vault_id, &root, None, false, false).unwrap();
            let mut ids: Vec<(String, bool)> =
                model.nodes.iter().map(|n| (n.id.clone(), n.exists)).collect();
            ids.sort();
            (ids, model_links(&model.nodes, &model.edges), model.version)
        };
        let behind = build();
        assert!(!caught_up(), "still behind");
        conn.execute(
            "DELETE FROM resolved_graph_edges WHERE source LIKE '%A.md' AND target LIKE '%B.md'",
            [],
        )
        .unwrap();
        ready_edges(&conn, &vault_id, &root);
        assert!(caught_up());
        assert!(!caught_up(), "told once");
        assert!(crate::db::current_graph_version(Some(&conn)) > behind.2);
        let settled = build();
        // Without a finished build the whole vault is resolved in memory.
        conn.execute(
            "UPDATE maintenance_state SET state='stale' WHERE task='resolved_graph_edges'",
            [],
        )
        .unwrap();
        let full = build();
        assert_eq!((settled.0, settled.1), (full.0, full.1));
    }

    #[test]
    fn a_cache_that_is_behind_still_serves_the_graphs() {
        let (_dir, conn, vault_id, root) = behind_fixture();
        let marker = ("A.md".to_string(), "B.md".to_string());
        let dead = |id: &str| id == "Gone.md" || id == "Old.md";

        let model = build_graph_model(&conn, &vault_id, &root, None, false, false).unwrap();
        assert!(model_links(&model.nodes, &model.edges).contains(&marker), "binary model");
        assert!(!model.nodes.iter().any(|node| dead(&node.id)));

        let hub = crate::path_util::path_id(&root.join("Hub.md"));
        for max in [5, 2500] {
            let payload = get_graph_neighborhood_impl(
                &conn,
                &vault_id,
                &root,
                None,
                Some(hub.clone()),
                Some("A.md".into()),
                Some(max),
                Some(false),
            )
            .unwrap();
            assert!(
                payload.links.iter().any(|link| {
                    (link.source == marker.0 && link.target == marker.1)
                        || (link.source == marker.1 && link.target == marker.0)
                }),
                "neighbourhood of {max}"
            );
            assert!(!payload.nodes.iter().any(|node| dead(&node.id)), "{max}");
        }

        let graph =
            crate::resolver::build_graph(&conn, Some(&vault_id), Some(&root), None).unwrap();
        assert!(graph
            .links
            .iter()
            .any(|link| link.source == marker.0 && link.target == marker.1));
        assert!(!graph.nodes.iter().any(|node| dead(&node.id)));
    }

    #[test]
    fn neighborhood_from_edges_matches_the_full_model() {
        let (_dir, conn, vault_id, root) = fixture();
        // A hub with two spokes, a second hop, a missing target and a few
        // unlinked notes that only fill spare slots.
        add_note(&conn, &vault_id, &root, "Hub.md", "[[A]] [[B]] [[Ghost]]", &[]);
        add_note(&conn, &vault_id, &root, "F/A.md", "[[C]] [[Hub]]", &[]);
        add_note(&conn, &vault_id, &root, "B.md", "x", &[]);
        add_note(&conn, &vault_id, &root, "C.md", "x", &[]);
        for i in 0..6 {
            add_note(&conn, &vault_id, &root, &format!("Z{i}.md"), "x", &[]);
        }
        let active = crate::path_util::path_id(&root.join("Hub.md"));
        let run = |max: usize| {
            get_graph_neighborhood_impl(
                &conn,
                &vault_id,
                &root,
                None,
                Some(active.clone()),
                None,
                Some(max),
                Some(false),
            )
            .unwrap()
        };
        let model = run(5);
        ready_edges(&conn, &vault_id, &root);
        assert!(crate::resolver::resolved_edges_current(&conn, &vault_id));
        let fast = run(5);
        let ids = |payload: &GraphNeighborhoodPayload| {
            let mut ids: Vec<String> = payload.nodes.iter().map(|n| n.id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&fast), ids(&model));
        assert_eq!(fast.total_nodes, model.total_nodes);
        assert_eq!(fast.total_links, model.total_links);
        assert_eq!(fast.links.len(), model.links.len());
        assert!(fast.truncated);
        for node in &fast.nodes {
            let same = model.nodes.iter().find(|n| n.id == node.id).unwrap();
            assert_eq!(node.links_count, same.links_count, "{}", node.id);
            assert_eq!(node.exists, same.exists, "{}", node.id);
        }
    }

    /// The string-pair construction the streamed one replaces, kept to prove
    /// that both give the same graph.
    fn reference_model(
        conn: &Connection,
        vault_id: &str,
        root: &Path,
    ) -> (Vec<ModelNode>, Vec<ModelEdge>) {
        let root_key = crate::vault_tree::vault_root_key(root);
        let mut stmt = conn
            .prepare("SELECT path, title FROM knowledge_notes WHERE vault_id=?1 AND deleted=0")
            .unwrap();
        let mut notes: Vec<(String, String)> = stmt
            .query_map([vault_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .filter_map(|(path, title)| {
                crate::vault_tree::relative_slashes(root, Path::new(&path)).map(|rel| (rel, title))
            })
            .collect();
        notes.sort_by(|a, b| a.0.cmp(&b.0));
        let mut nodes: Vec<ModelNode> = notes
            .iter()
            .map(|(rel, title)| ModelNode {
                id: rel.clone(),
                title: title.clone(),
                exists: true,
                kind: NODE_KIND_NOTE,
                folder_path: None,
                tag: None,
                degree: 0,
            })
            .collect();
            let existing_lower: HashMap<String, usize> = notes
                .iter()
                .enumerate()
                .map(|(i, (rel, _))| (rel.to_lowercase(), i))
                .collect();
            let mut ghost_ids: HashMap<String, String> = HashMap::new();
            let mut raw_edges: Vec<(String, String)> = Vec::new();
            let mut seen_edges: HashSet<(String, String)> = HashSet::new();
            for (source_abs, target_raw) in crate::resolver::resolved_edges_for_vault(conn, root).unwrap() {
                let Some(source_rel) =
                    crate::vault_tree::relative_slashes(root, Path::new(&source_abs))
                        .or_else(|| {
                            crate::vault_tree::relative_slashes_from_key(&root_key, &source_abs)
                        })
                else {
                    continue;
                };
                let Some(source_idx) = existing_lower.get(&source_rel.to_lowercase()) else {
                    continue;
                };
                let target_id = if let Some(target_rel) =
                    crate::vault_tree::relative_slashes(root, Path::new(&target_raw))
                        .or_else(|| {
                            crate::vault_tree::relative_slashes_from_key(&root_key, &target_raw)
                        })
                {
                    match existing_lower.get(&target_rel.to_lowercase()) {
                        Some(_) => target_rel,
                        None => {
                            let key = target_rel.to_lowercase();
                            ghost_ids
                                .entry(key)
                                .or_insert_with(|| target_rel.clone())
                                .clone()
                        }
                    }
                } else {
                    let key = target_raw.to_lowercase();
                    ghost_ids
                        .entry(key)
                        .or_insert_with(|| target_raw.clone())
                        .clone()
                };
                let source_id = nodes[*source_idx].id.clone();
                if source_id == target_id {
                    continue;
                }
                let pair = if source_id <= target_id {
                    (source_id.clone(), target_id.clone())
                } else {
                    (target_id.clone(), source_id.clone())
                };
                if seen_edges.insert(pair) {
                    raw_edges.push((source_id, target_id));
                }
            }
            let mut ghosts: Vec<String> = ghost_ids.into_values().collect();
            ghosts.sort();
            for ghost in &ghosts {
                nodes.push(ModelNode {
                    id: ghost.clone(),
                    title: ghost.clone(),
                    exists: false,
                    kind: NODE_KIND_MISSING,
                    folder_path: None,
                    tag: None,
                    degree: 0,
                });
            }
            let mut index: HashMap<String, u32> = HashMap::new();
            for (i, node) in nodes.iter().enumerate() {
                index.insert(node.id.to_lowercase(), i as u32);
            }
            let mut edges: Vec<ModelEdge> = Vec::new();
            for (source, target) in raw_edges {
                let Some(&source_idx) = index.get(&source.to_lowercase()) else {
                    continue;
                };
                let Some(&target_idx) = index.get(&target.to_lowercase()) else {
                    continue;
                };
                edges.push(ModelEdge {
                    source: source_idx,
                    target: target_idx,
                    kind: EDGE_KIND_LINK,
                });
                nodes[source_idx as usize].degree += 1;
                nodes[target_idx as usize].degree += 1;
            }
        (nodes, edges)
    }

    /// Makes hand-written edge rows count as current. A real rebuild would
    /// replace them, so only the edge task's row is written by hand.
    fn trust_edges(conn: &Connection, vault_id: &str) {
        crate::resolver::mark_edge_targets_ready(conn, vault_id);
        conn.execute(
            "INSERT OR REPLACE INTO maintenance_state(vault_id,task,state,cursor,updated_at)
             SELECT id,?2,'done',revision||'|0|',0 FROM knowledge_vaults WHERE id=?1",
            params![vault_id, crate::resolver::RESOLVED_EDGES_TASK],
        )
        .unwrap();
    }

    /// `notes` rows without files, `edges` as `(source number, target string)`.
    fn synthetic(
        conn: &Connection,
        vault_id: &str,
        root: &Path,
        rels: &[String],
        edges: &[(usize, String)],
    ) -> Vec<String> {
        let paths: Vec<String> = rels
            .iter()
            .map(|rel| {
                crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
            })
            .collect();
        conn.execute_batch("BEGIN").unwrap();
        for (i, (rel, path)) in rels.iter().zip(&paths).enumerate() {
            let title = Path::new(rel).file_stem().unwrap().to_string_lossy();
            conn.prepare_cached(
                "INSERT INTO knowledge_notes(id,vault_id,path,title,hash) VALUES(?1,?2,?3,?4,'h')",
            )
            .unwrap()
            .execute(params![format!("{vault_id}-{i}"), vault_id, path, title])
            .unwrap();
        }
        for (source, target) in edges {
            conn.prepare_cached("INSERT OR IGNORE INTO resolved_graph_edges(source,target) VALUES(?1,?2)")
                .unwrap()
                .execute(params![paths[*source], target])
                .unwrap();
        }
        conn.execute_batch("COMMIT").unwrap();
        trust_edges(conn, vault_id);
        paths
    }

    fn comparable(nodes: &[ModelNode], edges: &[ModelEdge]) -> (Vec<(String, String, bool, u8, u32)>, Vec<(u32, u32, u8)>) {
        let mut edges: Vec<(u32, u32, u8)> = edges.iter().map(|e| (e.source, e.target, e.kind)).collect();
        edges.sort_unstable();
        let nodes = nodes
            .iter()
            .map(|n| (n.id.clone(), n.title.clone(), n.exists, n.kind, n.degree))
            .collect();
        (nodes, edges)
    }

    #[test]
    fn streamed_edge_model_is_identical_to_the_string_pair_one() {
        let (_dir, conn, vault_id, root) = fixture();
        let rels: Vec<String> = ["b.md", "a.md", "Sub/Deep/c.md", "Sub/d.md", "\u{c9}t\u{e9}.md", "Z.md"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let abs = |rel: &str| {
            crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
        };
        let edges: Vec<(usize, String)> = vec![
            (0, abs("a.md")),
            (1, abs("b.md")),
            (0, abs("b.md")),
            (2, "Ghost".into()),
            (3, "ghost".into()),
            (0, "GHOST".into()),
            (3, "\u{e9}TUDE".into()),
            (4, "\u{c9}tude".into()),
            (4, abs("Sub/Deep/c.md")),
            (2, abs("\u{c9}t\u{e9}.md")),
            (5, abs("Sub/missing.md")),
            (1, abs("sub/MISSING.md")),
        ];
        synthetic(&conn, &vault_id, &root, &rels, &edges);
        assert!(crate::resolver::resolved_edges_current(&conn, &vault_id));
        let (nodes, edges, _) = build_note_graph_model(&conn, &vault_id, &root, None).map(|m| (m.0, m.1, m.2)).unwrap();
        let (old_nodes, old_edges) = reference_model(&conn, &vault_id, &root);
        assert_eq!(comparable(&nodes, &edges), comparable(&old_nodes, &old_edges));
        assert!(old_edges.len() >= 7);
    }

    #[test]
    fn one_tag_on_many_notes_grows_about_linearly() {
        let time = |count: usize| {
            let (_dir, conn, vault_id, root) = fixture();
            let rels: Vec<String> = (0..count).map(|i| format!("n{i:06}.md")).collect();
            let paths = synthetic(&conn, &vault_id, &root, &rels, &[]);
            conn.execute_batch("BEGIN").unwrap();
            for path in &paths {
                conn.prepare_cached("INSERT INTO notes(id,title,path) VALUES(?1,'n',?1)")
                    .unwrap()
                    .execute([path])
                    .unwrap();
                conn.prepare_cached("INSERT INTO tags(note_id,tag_name) VALUES(?1,'@big')")
                    .unwrap()
                    .execute([path])
                    .unwrap();
            }
            conn.execute_batch("COMMIT").unwrap();
            let started = std::time::Instant::now();
            let model = build_graph_model(&conn, &vault_id, &root, None, false, true).unwrap();
            assert_eq!(model.edges.len(), count);
            started.elapsed()
        };
        let small = time(5_000);
        let large = time(50_000);
        // Ten times the notes: linear work stays far below the 100x of a
        // quadratic loop.
        assert!(
            large < small * 30 + std::time::Duration::from_millis(500),
            "{small:?} -> {large:?}"
        );
    }

    #[test]
    fn a_neighbourhood_call_reuses_the_vault_totals() {
        let (_dir, conn, vault_id, root) = fixture();
        let rels: Vec<String> = (0..8).map(|i| format!("n{i}.md")).collect();
        synthetic(&conn, &vault_id, &root, &rels, &[(0, "Ghost".into()), (1, "Ghost".into())]);
        let call = || {
            get_graph_neighborhood_impl(&conn, &vault_id, &root, None, None, None, Some(3), Some(false))
                .unwrap()
        };
        let first = call();
        assert_eq!((first.total_nodes, first.total_links), (9, 2));
        conn.execute("DELETE FROM resolved_graph_edges", []).unwrap();
        let second = call();
        assert_eq!((second.total_nodes, second.total_links), (9, 2));
    }

    #[test]
    fn a_new_process_reads_the_stored_totals_instead_of_counting() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let file = dir.path().join("totals.sqlite");
        let conn = crate::db::Database::open(&file).unwrap().conn;
        let vault_id = knowledge::vault(&conn, &root).unwrap();
        let rels: Vec<String> = (0..8).map(|i| format!("n{i}.md")).collect();
        synthetic(&conn, &vault_id, &root, &rels, &[(0, "Ghost".into()), (1, "Ghost".into())]);
        keep_vault_totals(&conn, &vault_id, &root).unwrap();
        // As after a restart: nothing remembered, and nothing left to count.
        let forget = || totals_cache().lock().unwrap().clear();
        forget();
        conn.execute("DELETE FROM resolved_graph_edges", []).unwrap();
        let totals = vault_totals(&conn, &vault_id, &root).unwrap();
        assert_eq!((totals.notes, totals.links), (8, 2));
        // Old ones are returned at once and counted again beside the caller.
        conn.execute_batch(
            "UPDATE knowledge_vaults SET revision=revision+1;
             UPDATE maintenance_state SET updated_at=updated_at-3600 WHERE task='graph_totals';",
        )
        .unwrap();
        forget();
        let stale = vault_totals(&conn, &vault_id, &root).unwrap();
        assert_eq!(stale.links, 2);
        let started = Instant::now();
        while stored_totals(&conn, &vault_id).unwrap().unwrap().2.links != 0 {
            assert!(started.elapsed().as_secs() < 30, "never counted again");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A vault of eight notes and two links in a file, with stored totals.
    fn stored_vault() -> (tempfile::TempDir, Connection, String, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let file = dir.path().join("totals.sqlite");
        let conn = crate::db::Database::open(&file).unwrap().conn;
        let vault_id = knowledge::vault(&conn, &root).unwrap();
        let rels: Vec<String> = (0..8).map(|i| format!("n{i}.md")).collect();
        synthetic(&conn, &vault_id, &root, &rels, &[(0, "Ghost".into()), (1, "Ghost".into())]);
        keep_vault_totals(&conn, &vault_id, &root).unwrap();
        let key = format!("{}|{vault_id}", conn.path().unwrap());
        (dir, conn, vault_id, root, key)
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed().as_secs() < 30, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Makes what is remembered old enough to be looked at again.
    fn age_remembered_totals(key: &str) {
        let past = std::time::Duration::from_secs(TOTALS_REUSE_SECS + 1);
        if let Some(entry) = totals_cache().lock().unwrap().get_mut(key) {
            entry.1 = Instant::now().checked_sub(past).unwrap();
        }
    }

    #[test]
    fn old_totals_are_counted_again_after_a_count_that_failed() {
        let (_dir, conn, vault_id, root, key) = stored_vault();
        conn.execute_batch(
            "UPDATE knowledge_vaults SET revision=revision+1;
             UPDATE maintenance_state SET updated_at=updated_at-3600 WHERE task='graph_totals';
             ALTER TABLE resolved_graph_edges RENAME TO edges_away;",
        )
        .unwrap();
        assert_eq!(vault_totals(&conn, &vault_id, &root).unwrap().links, 2);
        wait_until("the count never ended", || !counting().lock().unwrap().contains(&key));
        conn.execute_batch(
            "ALTER TABLE edges_away RENAME TO resolved_graph_edges;
             DELETE FROM resolved_graph_edges;",
        )
        .unwrap();
        age_remembered_totals(&key);
        vault_totals(&conn, &vault_id, &root).unwrap();
        wait_until("never counted again", || {
            stored_totals(&conn, &vault_id).unwrap().unwrap().2.links == 0
        });
    }

    #[test]
    fn totals_a_day_old_are_counted_again_at_an_unchanged_revision() {
        let (_dir, conn, vault_id, root, key) = stored_vault();
        conn.execute_batch(
            "DELETE FROM resolved_graph_edges;
             UPDATE maintenance_state SET updated_at=updated_at-90000 WHERE task='graph_totals';",
        )
        .unwrap();
        totals_cache().lock().unwrap().remove(&key);
        // Returned at once, and not taken as current from then on.
        assert_eq!(vault_totals(&conn, &vault_id, &root).unwrap().links, 2);
        let revision = vault_revision(&conn, &vault_id).unwrap();
        // Copied out, so that a failure does not leave the cache locked.
        let remembered = totals_cache().lock().unwrap().get(&key).copied();
        if let Some((seen, _, totals)) = remembered {
            assert!(seen != revision || totals.links == 0);
        }
        wait_until("never counted again", || {
            stored_totals(&conn, &vault_id).unwrap().unwrap().2.links == 0
        });
    }

    #[test]
    fn neighbourhood_lookups_use_indexes() {
        let (_dir, conn, _vault_id, _root) = fixture();
        for sql in [NEIGHBORS_SQL, TOP_DEGREE_SQL, NOTE_TITLE_SQL, FIND_NOTE_SQL] {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let params: Vec<String> = (0..stmt.parameter_count()).map(|_| "1".into()).collect();
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(params), |r| r.get(3))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let plan = plan.join("\n");
            assert!(plan.contains("INDEX"), "{sql}: {plan}");
            assert!(
                !plan.lines().any(|l| l.starts_with("SCAN") && !l.starts_with("SCAN x")),
                "{sql}: {plan}"
            );
        }
        let plan: String = conn
            .query_row(&format!("EXPLAIN QUERY PLAN {FIND_NOTE_SQL}"), ["1", "1"], |r| r.get(3))
            .unwrap();
        assert!(plan.contains("idx_knowledge_notes_path_nocase"), "{plan}");
    }

    #[test]
    fn finding_ids_keeps_precedence_and_stops_early() {
        let node = |id: &str, kind: u8| CachedNode {
            id: id.into(),
            title: None,
            kind,
            exists: true,
            degree: 0,
        };
        let nodes = vec![
            node("x.md", NODE_KIND_NOTE),
            node("X", NODE_KIND_MISSING),
            node("Y.md", NODE_KIND_NOTE),
            node("y.md", NODE_KIND_NOTE),
            node("z.md", NODE_KIND_NOTE),
        ];
        let root = Path::new("/vault");
        let ids: Vec<String> = ["y", "x", "X.md", "y.md", "nope"].iter().map(|s| s.to_string()).collect();
        let (found, _) = match_nodes(&nodes, &ids, root);
        let found: Vec<(&str, u32)> = found.iter().map(|m| (m.id.as_str(), m.index)).collect();
        // "x" is the note's name without `.md`, seen before the ghost "X".
        assert_eq!(found, [("Y.md", 2), ("x.md", 0)]);
        let (_, scanned) = match_nodes(&nodes, &["x.md".to_string(), "y.md".to_string()], root);
        assert_eq!(scanned, 3);
    }


    #[cfg(windows)]
    fn peak_working_set_mb() -> u64 {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        counters.PeakWorkingSetSize as u64 / (1024 * 1024)
    }

    #[cfg(not(windows))]
    fn peak_working_set_mb() -> u64 {
        0
    }

    /// Run alone, so the peak belongs to it:
    /// `cargo test --lib graph_at_scale -- --ignored --nocapture`
    #[test]
    #[ignore = "timing and memory report"]
    fn graph_at_scale() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        // On disk, so the peak is not mostly the database itself.
        let db_file = root.join("graph.db").to_string_lossy().to_string();
        let conn = crate::db::Database::open(&db_file).unwrap().conn;
        crate::knowledge::schema::create_deferred_indexes_if_small(&conn).unwrap();
        let vault_id = knowledge::vault(&conn, &root).unwrap();
        let count = 200_000usize;
        let rels: Vec<String> = (0..count)
            .map(|i| format!("d{:03}/n{i:06}.md", i % 500))
            .collect();
        let paths: Vec<String> = rels
            .iter()
            .map(|rel| {
                crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
            })
            .collect();
        let edges: Vec<(usize, String)> = (0..count)
            .flat_map(|i| (1..=5).map(move |k| (i, (i * 7 + k * 7919) % count)))
            .map(|(i, j)| (i, paths[j].clone()))
            .collect();
        synthetic(&conn, &vault_id, &root, &rels, &edges);
        conn.execute(
            "INSERT INTO graph_node_degree(vault_id,note_id,degree)
             SELECT ?1, node, count(*) FROM (
                 SELECT source AS node FROM resolved_graph_edges
                 UNION ALL SELECT target FROM resolved_graph_edges) GROUP BY node",
            [&vault_id],
        )
        .unwrap();
        drop((edges, paths, rels));
        let before = peak_working_set_mb();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        let neighbourhood = || {
            let t = Instant::now();
            let page = get_graph_neighborhood_impl(
                &conn,
                &vault_id,
                &root,
                None,
                Some(crate::path_util::path_id(&root.join("d007").join("n000007.md"))),
                None,
                Some(500),
                Some(false),
            )
            .unwrap();
            (page.nodes.len(), ms(t))
        };
        let (nodes, first_ms) = neighbourhood();
        let (_, next_ms) = neighbourhood();
        let t = Instant::now();
        let bytes = graph_binary_bytes(&conn, &vault_id, &root, None, false, false).unwrap();
        let binary_ms = ms(t);
        let version = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let edge_count = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
        let t = Instant::now();
        let found = find_graph_nodes_page(
            &vault_id,
            &root,
            version,
            version,
            vec!["d499/n199999.md".into(), "d000/n000000".into()],
            false,
            false,
        )
        .unwrap();
        let find_ms = ms(t);
        assert_eq!(found.items.len(), 2);
        println!(
            "notes={count} edges={edge_count} binary={binary_ms:.0}ms peak_before={before}MB \
             peak_after={}MB neighbourhood({nodes}) first={first_ms:.0}ms next={next_ms:.1}ms find={find_ms:.0}ms",
            peak_working_set_mb()
        );
    }
}

//! Paged, binary, and indexed graph read commands for 1M-note vaults.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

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
        });
        if !group.paths.contains(&note_path) {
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

fn build_note_graph_model(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
) -> Result<(Vec<ModelNode>, Vec<ModelEdge>, u64), String> {
    let version = crate::db::current_graph_version(Some(conn));
    let router_idle = router
        .map(|router| router.active_relocations().is_empty())
        .unwrap_or(true);
    if crate::resolver::resolved_edges_current(conn, vault_id) && router_idle {
        let root_key = crate::vault_tree::vault_root_key(root);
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
                if let Some(rel) = crate::vault_tree::relative_slashes(root, Path::new(&path))
                    .or_else(|| crate::vault_tree::relative_slashes_from_key(&root_key, &path))
                {
                    notes.push((rel, title));
                }
            }
        }
        if !notes.is_empty() {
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
            for (source_abs, target_raw) in crate::resolver::resolved_edges_for_vault(conn, root)? {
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
            return Ok((nodes, edges, version));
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
    let mut index: HashMap<String, u32> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        index.insert(node.id.to_lowercase(), i as u32);
    }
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
    Ok((nodes, edges, version))
}

fn build_graph_model(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    include_folders: bool,
    include_topics: bool,
) -> Result<GraphModel, String> {
    let (mut nodes, mut edges, version) = build_note_graph_model(conn, vault_id, root, router)?;
    let note_count = nodes.len();
    let mut index: HashMap<String, u32> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        index.insert(node.id.to_lowercase(), i as u32);
    }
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
    let mut hidden_topic_count = if include_topics { 0 } else { topic_count };
    if include_topics {
        // Topic note references use stored absolute vault paths; resolve them
        // to the note node ids through the vault root.
        let root_key = crate::vault_tree::vault_root_key(root);
        for group in topic_groups {
            let mut resolved: Vec<u32> = Vec::new();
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
                        && !resolved.contains(&idx)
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
    } else if hidden_topic_count > 0 {
        // Topic count already computed; no nodes added.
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

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(crate) fn encode_graph_binary(model: &GraphModel, include_topics: bool) -> Vec<u8> {
    let node_count = model.nodes.len() as u32;
    let edge_count = model.edges.len() as u32;
    let (domain, domain_hash) = compute_domains(&model.nodes, &model.edges);
    let _ = include_topics;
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

#[derive(Clone)]
struct CachedNode {
    id: String,
    title: String,
    kind: u8,
    exists: bool,
    degree: u32,
}

struct GraphBinaryCache {
    vault_id: String,
    root_key: String,
    graph_version: u64,
    vault_revision: i64,
    include_folders: bool,
    include_topics: bool,
    nodes: Vec<CachedNode>,
}

fn vault_revision(conn: &Connection, vault_id: &str) -> i64 {
    conn.query_row(
        "SELECT COALESCE(revision,0) FROM knowledge_vaults WHERE id=?1",
        [vault_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

fn graph_cache() -> &'static Mutex<HashMap<String, GraphBinaryCache>> {
    static CACHE: OnceLock<Mutex<HashMap<String, GraphBinaryCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_entry_for<'a>(
    guard: &'a HashMap<String, GraphBinaryCache>,
    vault_id: &str,
) -> Option<&'a GraphBinaryCache> {
    guard.get(vault_id)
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
            node.id.as_str()
        };
        crate::path_util::path_id(&root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    } else {
        node.id.clone()
    }
}

fn root_key_of(root: &Path) -> String {
    crate::vault_tree::vault_root_key(root)
}

fn ensure_graph_cache(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    include_folders: bool,
    include_topics: bool,
    expected_version: Option<u64>,
) -> Result<bool, String> {
    let root_key = root_key_of(root);
    let current_version = crate::db::current_graph_version(Some(conn));
    let revision = vault_revision(conn, vault_id);
    if let Some(expected) = expected_version {
        if expected != current_version {
            return Ok(false);
        }
    }
    {
        let guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = cache_entry_for(&guard, vault_id) {
            if cache.root_key == root_key
                && cache.graph_version == current_version
                && cache.vault_revision == revision
                && cache.include_folders == include_folders
                && cache.include_topics == include_topics
            {
                return Ok(true);
            }
        }
    }
    let model = build_graph_model(conn, vault_id, root, router, include_folders, include_topics)?;
    let nodes = model
        .nodes
        .iter()
        .map(|node| CachedNode {
            id: node.id.clone(),
            title: node.title.clone(),
            kind: node.kind,
            exists: node.exists,
            degree: node.degree,
        })
        .collect();
    let mut guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(
        vault_id.to_string(),
        GraphBinaryCache {
            vault_id: vault_id.to_string(),
            root_key,
            graph_version: current_version,
            vault_revision: revision,
            include_folders,
            include_topics,
            nodes,
        },
    );
    Ok(true)
}

/// Looks up the current cache for a versioned request. Returns `Ok(None)`
/// when the graph version (or vault/layer identity) is stale.
fn lookup_cache(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    graph_version: u64,
    include_folders: bool,
    include_topics: bool,
) -> Result<Option<Vec<CachedNode>>, String> {
    let current = crate::db::current_graph_version(Some(conn));
    let revision = vault_revision(conn, vault_id);
    let root_key = root_key_of(root);
    {
        let guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = cache_entry_for(&guard, vault_id) {
            // A cached graph with different layer flags can never resolve
            // these indices: treat the version as stale.
            if cache.root_key != root_key
                || cache.graph_version != graph_version
                || cache.include_folders != include_folders
                || cache.include_topics != include_topics
            {
                return Ok(None);
            }
            if graph_version != current {
                // Another vault may have advanced the process-wide counter
                // while this vault's own revision is unchanged.
                if cache.vault_revision != revision {
                    return Ok(None);
                }
            }
            return Ok(Some(cache.nodes.clone()));
        }
        if graph_version != current {
            return Ok(None);
        }
        // Switching vaults makes a previously loaded graphVersion stale even
        // if both vaults happen to share the same numeric revision.
        if guard
            .values()
            .any(|cache| cache.graph_version == graph_version)
        {
            return Ok(None);
        }
    }
    if !ensure_graph_cache(
        conn,
        vault_id,
        root,
        router,
        include_folders,
        include_topics,
        Some(graph_version),
    )? {
        return Ok(None);
    }
    let guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
    Ok(cache_entry_for(&guard, vault_id).map(|cache| cache.nodes.clone()))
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
    let model = build_graph_model(conn, vault_id, root, router, true, include_topics)?;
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
    let mut add_seed = |idx: usize,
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
    let bytes = encode_graph_binary(&model, include_topics);
    let cached_nodes = model
        .nodes
        .iter()
        .map(|node| CachedNode {
            id: node.id.clone(),
            title: node.title.clone(),
            kind: node.kind,
            exists: node.exists,
            degree: node.degree,
        })
        .collect();
    let mut guard = graph_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(
        vault_id.to_string(),
        GraphBinaryCache {
            vault_id: vault_id.to_string(),
            root_key: root_key_of(root),
            graph_version: model.version,
            vault_revision: vault_revision(conn, vault_id),
            include_folders,
            include_topics,
            nodes: cached_nodes,
        },
    );
    Ok(bytes)
}

pub(crate) fn graph_nodes_page(
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    graph_version: u64,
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
        conn,
        vault_id,
        root,
        router,
        graph_version,
        include_folders,
        include_topics,
    )?
    else {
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
            id: node.id.clone(),
            path: node_abs_path(root, node),
            title: node.title.clone(),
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
    conn: &Connection,
    vault_id: &str,
    root: &Path,
    router: Option<&PathRouter>,
    graph_version: u64,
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
        conn,
        vault_id,
        root,
        router,
        graph_version,
        include_folders,
        include_topics,
    )?
    else {
        return Ok(GraphNodeMatchesPage {
            stale: true,
            items: Vec::new(),
        });
    };
    let mut index_by_key: HashMap<String, u32> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        let key = node.id.to_lowercase();
        index_by_key.entry(key.clone()).or_insert(i as u32);
        if node.kind == NODE_KIND_NOTE {
            index_by_key
                .entry(strip_md_lower(&key))
                .or_insert(i as u32);
        }
    }
    let mut items = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for raw in ids {
        for key in lookup_keys_for(&raw, root) {
            if let Some(&index) = index_by_key.get(&key) {
                if seen.insert(index) {
                    items.push(GraphNodeMatch {
                        id: nodes[index as usize].id.clone(),
                        index,
                    });
                }
                break;
            }
        }
    }
    Ok(GraphNodeMatchesPage {
        stale: false,
        items,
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
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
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
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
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
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
        graph_nodes_page(
            &conn,
            &scope.vault_id,
            &scope.root,
            Some(&router),
            graph_version,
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
        let conn = crate::db::init_db(&app).map_err(|e| format!("STORAGE_ERROR: {e}"))?;
        let router = crate::relocation::router_from_app(&app);
        find_graph_nodes_page(
            &conn,
            &scope.vault_id,
            &scope.root,
            Some(&router),
            graph_version,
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
        let version = crate::db::current_graph_version(Some(&conn));
        let bytes = graph_binary_bytes(
            &conn,
            &vault_id,
            &root,
            None,
            true,
            false,
        )
        .unwrap();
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
            &conn,
            &vault_id,
            &root,
            None,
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
            &conn,
            &vault_id,
            &root,
            None,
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
            &conn,
            &vault_id,
            &root,
            None,
            version + 1,
            vec![0],
            true,
            false,
        )
        .unwrap();
        assert!(stale.stale);
        assert!(stale.items.is_empty());
        // Layer option mismatch is stale (indices are only meaningful together).
        let mismatched = graph_nodes_page(
            &conn,
            &vault_id,
            &root,
            None,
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
            &conn,
            &vault_id,
            &root,
            None,
            version,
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
            &conn,
            &vault_b,
            &root_b,
            None,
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
        let bytes = encode_graph_binary(&model, false);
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
}

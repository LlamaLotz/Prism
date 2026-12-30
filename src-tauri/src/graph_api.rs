//! Paged, binary, and indexed graph read commands for 1M-note vaults.

use serde::{Deserialize, Serialize};

use crate::db::{GraphLinkMeta, GraphNodeMeta};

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

#[tauri::command]
pub async fn get_graph_neighborhood(
    app: tauri::AppHandle,
    active_note_path: Option<String>,
    focus_id: Option<String>,
    max_nodes: Option<usize>,
    include_topics: Option<bool>,
) -> Result<GraphNeighborhoodPayload, String> {
    let _ = (app, active_note_path, focus_id, max_nodes, include_topics);
    Err("NOT_IMPLEMENTED: get_graph_neighborhood".into())
}

#[tauri::command]
pub async fn get_graph_binary(
    app: tauri::AppHandle,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    let _ = (app, include_folders, include_topics);
    Err("NOT_IMPLEMENTED: get_graph_binary".into())
}

#[tauri::command]
pub async fn get_graph_nodes(
    app: tauri::AppHandle,
    graph_version: u64,
    indices: Vec<u32>,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<GraphNodesPage, String> {
    let _ = (app, graph_version, indices, include_folders, include_topics);
    Err("NOT_IMPLEMENTED: get_graph_nodes".into())
}

#[tauri::command]
pub async fn find_graph_nodes(
    app: tauri::AppHandle,
    graph_version: u64,
    ids: Vec<String>,
    include_folders: Option<bool>,
    include_topics: Option<bool>,
) -> Result<GraphNodeMatchesPage, String> {
    let _ = (app, graph_version, ids, include_folders, include_topics);
    Err("NOT_IMPLEMENTED: find_graph_nodes".into())
}

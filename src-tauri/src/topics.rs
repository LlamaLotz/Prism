//! Paged topic summaries and topic note lists for large vaults.

use serde::{Deserialize, Serialize};

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetTopicSummariesRequest {
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicSummary {
    pub tag: String,
    pub note_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicSummariesPage {
    pub total_topics: usize,
    pub total_tagged_notes: usize,
    pub items: Vec<TopicSummary>,
    pub next_offset: Option<usize>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetTopicNotesRequest {
    pub tag: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicNoteItem {
    pub path: String,
    pub relative_path: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TopicNotesPage {
    pub tag: String,
    pub total_notes: usize,
    pub items: Vec<TopicNoteItem>,
    pub next_cursor: Option<String>,
}

#[tauri::command]
pub async fn get_topic_summaries(
    app: tauri::AppHandle,
    filter: Option<String>,
    sort: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<TopicSummariesPage, String> {
    let _ = (app, filter, sort, offset, limit);
    Err("NOT_IMPLEMENTED: get_topic_summaries".into())
}

#[tauri::command]
pub async fn get_topic_notes(
    app: tauri::AppHandle,
    tag: String,
    cursor: Option<String>,
    limit: Option<usize>,
) -> Result<TopicNotesPage, String> {
    let _ = (app, tag, cursor, limit);
    Err("NOT_IMPLEMENTED: get_topic_notes".into())
}

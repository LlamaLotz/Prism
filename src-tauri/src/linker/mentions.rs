//! Read-only unlinked mention scanning for high-scale vaults.

use serde::{Deserialize, Serialize};

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScanNoteMentionsRequest {
    pub note_path: String,
    pub content: String,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NoteMention {
    pub target_note_id: String,
    pub target_title: String,
    pub matched_text: String,
    pub start: usize,
    pub end: usize,
    pub ambiguous: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GetIncomingMentionsRequest {
    pub note_path: String,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IncomingMention {
    pub source_path: String,
    pub source_title: String,
    pub start_line: i64,
    pub end_line: i64,
    pub matched_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IncomingMentionsPage {
    pub items: Vec<IncomingMention>,
    pub truncated: bool,
}

#[tauri::command]
pub async fn scan_note_mentions(
    app: tauri::AppHandle,
    note_path: String,
    content: String,
    limit: Option<usize>,
) -> Result<Vec<NoteMention>, String> {
    let _ = (app, note_path, content, limit);
    Err("NOT_IMPLEMENTED: scan_note_mentions".into())
}

#[tauri::command]
pub async fn get_incoming_mentions(
    app: tauri::AppHandle,
    note_path: String,
    limit: Option<usize>,
) -> Result<IncomingMentionsPage, String> {
    let _ = (app, note_path, limit);
    Err("NOT_IMPLEMENTED: get_incoming_mentions".into())
}

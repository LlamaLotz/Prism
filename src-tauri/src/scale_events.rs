//! Event channel names and payloads for high-scale vault operations.
//! Mirrors `docs/IPC_CONTRACT.md` § High-Scale Vault, Relocation & Graph Accuracy.

use serde::{Deserialize, Serialize};

pub const VAULT_TREE_RESYNC_CHANNEL: &str = "vault-tree-resync";
pub const EMBEDDING_PROGRESS_CHANNEL: &str = "embedding-progress";
pub const INDEX_MAINTENANCE_PROGRESS_CHANNEL: &str = "index-maintenance-progress";

/// Sent instead of `vault-tree-delta` when more than 500 notes changed at once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultTreeResync {
    pub vault_path: String,
    pub revision: u64,
    pub graph_version: u64,
    pub reason: String,
}

/// Shared by `get_embedding_progress` and the `embedding-progress` event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingProgress {
    pub state: String,
    pub embedded_notes: u64,
    pub total_notes: u64,
    pub failed_notes: u64,
    pub reason: Option<String>,
    /// Sections of the note under way, sent only for a long one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_sections_done: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_sections_total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IndexMaintenanceProgress {
    pub stage: String,
    pub done: u64,
    pub total: u64,
    pub state: String,
    pub message: Option<String>,
}

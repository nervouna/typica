use crate::error::StorageError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use typica_model::{EncryptionMode, ItemKind, LinkType, PushMutation, SyncEntityType, SyncOp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateFilterField {
    CreatedAt,
    #[default]
    UpdatedAt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemFilter {
    pub folder_id: Option<String>,
    pub kind: Option<ItemKind>,
    pub tag: Option<String>,
    pub pinned: Option<bool>,
    pub encryption_mode: Option<EncryptionMode>,
    pub include_deleted: bool,
    pub limit: usize,
    pub offset: usize,
}

impl Default for ItemFilter {
    fn default() -> Self {
        Self {
            folder_id: None,
            kind: None,
            tag: None,
            pinned: None,
            encryption_mode: None,
            include_deleted: false,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSearchQuery {
    pub query: String,
    pub folder_id: Option<String>,
    pub kinds: Vec<ItemKind>,
    pub tags: Vec<String>,
    pub date_field: DateFilterField,
    pub date_from: Option<i64>,
    pub date_to: Option<i64>,
    pub limit: usize,
    pub offset: usize,
}

impl LocalSearchQuery {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            folder_id: None,
            kinds: Vec::new(),
            tags: Vec::new(),
            date_field: DateFilterField::UpdatedAt,
            date_from: None,
            date_to: None,
            limit: 20,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalSearchHit {
    pub item_id: String,
    pub title: String,
    pub kind: ItemKind,
    pub mime_type: String,
    pub folder_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub tags: Vec<String>,
    pub encryption_mode: EncryptionMode,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalSearchResult {
    pub query: String,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub results: Vec<LocalSearchHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    Pending,
    InFlight,
    Acked,
    Failed,
}

impl OutboxStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InFlight => "in_flight",
            Self::Acked => "acked",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for OutboxStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboxStatus {
    type Err = StorageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "in_flight" => Ok(Self::InFlight),
            "acked" => Ok(Self::Acked),
            "failed" => Ok(Self::Failed),
            _ => Err(StorageError::Validation(format!(
                "invalid outbox status: {s}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub id: i64,
    pub client_mutation_id: String,
    pub entity_type: SyncEntityType,
    pub entity_id: Option<String>,
    pub op: SyncOp,
    pub base_revision: Option<u64>,
    pub permanent: bool,
    pub data: Option<serde_json::Value>,
    pub payload: Option<serde_json::Value>,
    pub status: OutboxStatus,
    pub attempt_count: u32,
    pub next_retry_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl OutboxEntry {
    pub fn to_push_mutation(&self) -> PushMutation {
        PushMutation {
            client_mutation_id: self.client_mutation_id.clone(),
            entity_type: self.entity_type,
            entity_id: self.entity_id.clone(),
            op: self.op,
            base_revision: self.base_revision,
            permanent: self.permanent.then_some(true),
            data: self.data.clone(),
            payload: self.payload.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobCacheEntry {
    pub sha256: String,
    pub byte_size: u64,
    pub relative_path: String,
    pub pinned: bool,
    pub last_accessed_at: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobCacheStats {
    pub entry_count: usize,
    pub pinned_count: usize,
    pub total_bytes: u64,
    pub pinned_bytes: u64,
    pub unpinned_bytes: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionReport {
    pub evicted_sha256s: Vec<String>,
    pub evicted_bytes: u64,
    pub remaining_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub title: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub folder_id: Option<String>,
    pub pinned: bool,
    pub updated_at: i64,
    #[serde(default)]
    pub from_vault: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub link_type: LinkType,
    #[serde(default)]
    pub context_snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GraphSnapshot {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

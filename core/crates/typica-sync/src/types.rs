use crate::error::SyncError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::str::FromStr;
use std::time::Duration;
use typica_crypto::VaultMasterKey;
use typica_model::{
    AiIndexStatus, BlobMeta, ConfigEntry, Folder, ItemDetail, ItemKind, SyncEntityType, SyncOp, Tag,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignBlobRequest {
    pub sha256: String,
    pub mime_type: String,
    pub byte_size: u64,
    pub is_encrypted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartPresignInfo {
    #[serde(default)]
    pub create_url: Option<String>,
    #[serde(default)]
    pub part_size_bytes: Option<u64>,
    #[serde(default)]
    pub threshold_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignBlobResponse {
    pub exists: bool,
    #[serde(default)]
    pub deduplicated: bool,
    pub sha256: String,
    pub r2_key: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub byte_size: Option<u64>,
    #[serde(default)]
    pub upload_method: Option<String>,
    #[serde(default)]
    pub upload_url: Option<String>,
    #[serde(default)]
    pub commit_url: Option<String>,
    #[serde(default)]
    pub blob: Option<BlobMeta>,
    #[serde(default)]
    pub multipart: Option<MultipartPresignInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartCreateRequest {
    pub sha256: String,
    pub mime_type: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartCreateResponse {
    #[serde(default)]
    pub deduplicated: bool,
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub r2_key: Option<String>,
    pub sha256: String,
    #[serde(default)]
    pub blob: Option<BlobMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartPartResponse {
    pub part_number: u32,
    pub etag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartCompletePart {
    pub part_number: u32,
    pub etag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartCompleteRequest {
    pub sha256: String,
    pub parts: Vec<MultipartCompletePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultipartCompleteResponse {
    pub sha256: String,
    pub r2_key: String,
    pub byte_size: u64,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MultipartAbortResponse {
    #[serde(default)]
    pub aborted: bool,
    #[serde(default)]
    pub upload_id: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub r2_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadBlobResponse {
    pub sha256: String,
    pub r2_key: String,
    pub byte_size: u64,
    pub mime_type: String,
    #[serde(default)]
    pub deduplicated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadThumbnailResponse {
    pub sha256: String,
    pub thumb_r2_key: String,
    pub byte_size: u64,
    pub mime_type: String,
    #[serde(default)]
    pub etag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitBlobRequest {
    pub sha256: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    pub is_encrypted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_r2_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitBlobResponse {
    #[serde(flatten)]
    pub blob: BlobMeta,
    #[serde(default)]
    pub deduplicated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadBlobResult {
    pub blob: BlobMeta,
    pub deduplicated: bool,
    pub uploaded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    Inclusive { start: u64, end: u64 },
    From { start: u64 },
    Suffix { length: u64 },
}

impl ByteRange {
    pub fn to_header_value(self) -> Result<String, SyncError> {
        match self {
            Self::Inclusive { start, end } => {
                if end < start {
                    return Err(SyncError::InvalidRange(format!(
                        "range end ({end}) must be >= start ({start})"
                    )));
                }
                Ok(format!("bytes={start}-{end}"))
            }
            Self::From { start } => Ok(format!("bytes={start}-")),
            Self::Suffix { length } => {
                if length == 0 {
                    return Err(SyncError::InvalidRange(
                        "suffix range length must be > 0".to_owned(),
                    ));
                }
                Ok(format!("bytes=-{length}"))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total_size: Option<u64>,
}

impl ContentRange {
    pub fn parse(raw: &str) -> Result<Self, SyncError> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("bytes ")
            .or_else(|| trimmed.strip_prefix("BYTES "))
            .ok_or_else(|| SyncError::InvalidResponse(format!("invalid Content-Range: {raw}")))?;
        let (span, total_raw) = rest
            .split_once('/')
            .ok_or_else(|| SyncError::InvalidResponse(format!("invalid Content-Range: {raw}")))?;
        let (start_raw, end_raw) = span
            .split_once('-')
            .ok_or_else(|| SyncError::InvalidResponse(format!("invalid Content-Range: {raw}")))?;
        let start = start_raw.trim().parse::<u64>().map_err(|_| {
            SyncError::InvalidResponse(format!("invalid Content-Range start: {raw}"))
        })?;
        let end = end_raw
            .trim()
            .parse::<u64>()
            .map_err(|_| SyncError::InvalidResponse(format!("invalid Content-Range end: {raw}")))?;
        if end < start {
            return Err(SyncError::InvalidResponse(format!(
                "Content-Range end < start: {raw}"
            )));
        }
        let total_size = if total_raw.trim() == "*" {
            None
        } else {
            Some(total_raw.trim().parse::<u64>().map_err(|_| {
                SyncError::InvalidResponse(format!("invalid Content-Range total: {raw}"))
            })?)
        };
        Ok(Self {
            start,
            end,
            total_size,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedBlob {
    pub sha256: String,
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub etag: Option<String>,
    pub accept_ranges: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRangeChunk {
    pub sha256: String,
    pub bytes: Vec<u8>,
    pub status: u16,
    pub content_range: Option<ContentRange>,
    pub total_size: Option<u64>,
    pub content_type: String,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushMutationStatus {
    Applied,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushConflictDetail {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub base_revision: Option<u64>,
    #[serde(default)]
    pub current_revision: Option<u64>,
    #[serde(default)]
    pub conflict_item_id: Option<String>,
    #[serde(default)]
    pub conflict_item: Option<ItemDetail>,
    #[serde(default)]
    pub current_item: Option<ItemDetail>,
    #[serde(default)]
    pub current_entry: Option<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushMutationResult {
    pub client_mutation_id: String,
    pub status: PushMutationStatus,
    #[serde(default)]
    pub replayed: bool,
    pub entity_type: SyncEntityType,
    pub entity_id: String,
    pub op: SyncOp,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub permanent: Option<bool>,
    #[serde(default)]
    pub deleted_at: Option<i64>,
    #[serde(default)]
    pub item: Option<ItemDetail>,
    #[serde(default)]
    pub folder: Option<Folder>,
    #[serde(default)]
    pub tag: Option<Tag>,
    #[serde(default)]
    pub entry: Option<ConfigEntry>,
    #[serde(default)]
    pub base_revision: Option<u64>,
    #[serde(default)]
    pub current_revision: Option<u64>,
    #[serde(default)]
    pub conflict_item_id: Option<String>,
    #[serde(default)]
    pub conflict_item: Option<ItemDetail>,
    #[serde(default)]
    pub current_item: Option<ItemDetail>,
    #[serde(default)]
    pub current_entry: Option<ConfigEntry>,
    #[serde(default)]
    pub conflict: Option<PushConflictDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeltaPageStats {
    pub since_seq: u64,
    pub latest_seq: u64,
    pub entries_applied: usize,
    pub items_upserted: usize,
    pub items_deleted: usize,
    pub folders_upserted: usize,
    pub folders_deleted: usize,
    pub tags_upserted: usize,
    pub tags_deleted: usize,
    pub configs_upserted: usize,
    pub configs_deleted: usize,
    pub deleted_config_keys: BTreeSet<String>,
    pub recreated_config_keys: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeltaPullReport {
    pub starting_seq: u64,
    pub latest_seq: u64,
    pub pages_fetched: usize,
    pub entries_applied: usize,
    pub items_upserted: usize,
    pub items_deleted: usize,
    pub folders_upserted: usize,
    pub folders_deleted: usize,
    pub tags_upserted: usize,
    pub tags_deleted: usize,
    pub configs_upserted: usize,
    pub configs_deleted: usize,
    pub deleted_config_keys: BTreeSet<String>,
    pub recreated_config_keys: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcomeKind {
    Applied {
        seq: Option<u64>,
        replayed: bool,
    },
    Conflict {
        conflict_item_id: Option<String>,
        reason: String,
    },
    Retried {
        attempt_count: u32,
        next_retry_at: i64,
        error: String,
    },
    Failed {
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushMutationOutcome {
    pub client_mutation_id: String,
    pub entity_type: SyncEntityType,
    pub entity_id: Option<String>,
    pub op: SyncOp,
    pub kind: PushOutcomeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutboxPushReport {
    pub batches_sent: usize,
    pub mutations_processed: usize,
    pub applied_count: usize,
    pub conflict_count: usize,
    pub retried_count: usize,
    pub failed_count: usize,
    pub latest_seq: u64,
    pub outcomes: Vec<PushMutationOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncCycleReport {
    pub initial_pull: DeltaPullReport,
    pub push: OutboxPushReport,
    pub follow_up_pull: Option<DeltaPullReport>,
    pub final_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncWsEvent {
    pub seq: u64,
    pub entity_type: SyncEntityType,
    pub entity_id: String,
    pub op: SyncOp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncWsPong {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncWsMessage {
    Event(SyncWsEvent),
    Pong(SyncWsPong),
}

impl SyncWsMessage {
    pub fn parse_text(raw: &str) -> Result<Self, SyncError> {
        let val: serde_json::Value = serde_json::from_str(raw)?;
        if val.get("type").and_then(|v| v.as_str()) == Some("pong") {
            let pong: SyncWsPong = serde_json::from_value(val)?;
            return Ok(Self::Pong(pong));
        }
        let event: SyncWsEvent = serde_json::from_value(val)?;
        Ok(Self::Event(event))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncNotification {
    Connected {
        reconnect_attempt: u32,
    },
    WsEvent(SyncWsEvent),
    GapDetected {
        expected_min_seq: u64,
        received_seq: u64,
    },
    PongSeqBehind {
        local_seq: u64,
        remote_seq: u64,
    },
    DeltaSynced(DeltaPullReport),
    OutboxPushed(OutboxPushReport),
    Disconnected {
        reason: String,
    },
    Reconnecting {
        attempt: u32,
        delay_ms: i64,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchOptions {
    pub pull_only: bool,
    pub max_events: Option<usize>,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchStopReason {
    MaxEvents,
    Timeout,
    Shutdown,
    #[default]
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchReport {
    pub events_received: usize,
    pub deltas_pulled: usize,
    pub entries_applied: usize,
    pub pushed_acked: usize,
    pub pushed_rejected: usize,
    pub pushed_conflicts: usize,
    pub conflict_item_ids: Vec<String>,
    pub reconnect_count: u32,
    pub final_seq: u64,
    pub stop_reason: WatchStopReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RemoteSearchMode {
    #[serde(rename = "keyword", alias = "fts", alias = "fts5", alias = "fts5_only")]
    Fts,
    #[serde(rename = "semantic", alias = "semantic_only")]
    Semantic,
    #[default]
    #[serde(rename = "hybrid")]
    Hybrid,
}

impl RemoteSearchMode {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Fts => "keyword",
            Self::Semantic => "semantic",
            Self::Hybrid => "hybrid",
        }
    }
}

impl FromStr for RemoteSearchMode {
    type Err = SyncError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fts" | "fts5" | "keyword" => Ok(Self::Fts),
            "semantic" => Ok(Self::Semantic),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(SyncError::InvalidRequest(format!(
                "unsupported search mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSearchRequest {
    pub query: String,
    #[serde(default)]
    pub mode: RemoteSearchMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ItemKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteSearchHit {
    pub item_id: String,
    pub title: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub fts_rank: Option<u32>,
    #[serde(default)]
    pub vector_rank: Option<u32>,
    #[serde(default)]
    pub vector_score: Option<f64>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteSearchResponse {
    pub query: String,
    #[serde(default, alias = "mode")]
    pub mode_requested: String,
    #[serde(default)]
    pub mode_used: String,
    #[serde(default)]
    pub degraded: bool,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub results: Vec<RemoteSearchHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiIndexStatusResponse {
    pub item_id: String,
    pub ai_index_status: AiIndexStatus,
    pub ai_enabled: bool,
    #[serde(default)]
    pub policy_reason: Option<String>,
    pub revision: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReindexResponse {
    pub item_id: String,
    pub queued: bool,
    pub ai_index_status: AiIndexStatus,
    #[serde(default)]
    pub reason: Option<String>,
}

pub const AI_GLOBAL_ENABLED_KEY: &str = "ai.global_enabled";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiGlobalPolicy {
    pub key: String,
    pub enabled: bool,
    pub configured: bool,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

impl AiGlobalPolicy {
    pub fn parse_enabled_value(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Bool(enabled) => *enabled,
            serde_json::Value::Object(map) => map
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            _ => true,
        }
    }

    pub fn from_config_entry(entry: Option<&ConfigEntry>) -> Self {
        match entry {
            Some(cfg) => Self {
                key: AI_GLOBAL_ENABLED_KEY.to_owned(),
                enabled: Self::parse_enabled_value(&cfg.value),
                configured: true,
                revision: Some(cfg.revision),
                updated_at: Some(cfg.updated_at),
            },
            None => Self {
                key: AI_GLOBAL_ENABLED_KEY.to_owned(),
                enabled: true,
                configured: false,
                revision: None,
                updated_at: None,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteVaultParams {
    pub configured: bool,
    #[serde(default)]
    pub vault_kdf_salt: Option<String>,
    #[serde(default)]
    pub vault_key_check: Option<String>,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RekeyedRemoteRevision {
    pub id: String,
    pub item_id: String,
    pub revision: u64,
    pub encryption_meta_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_inline: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteVaultSetupRequest {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rekeyed_revisions: Vec<RekeyedRemoteRevision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteVaultSetupResponse {
    pub configured: bool,
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub rekeyed_revisions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRotationReport {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub wrapped_vmk_by_recovery: String,
    pub recovery_key_mnemonic: String,
    pub recovery_key_base32: String,
    pub rekeyed_items: usize,
    pub rekeyed_revisions_count: usize,
    pub synced_remote: bool,
    pub pushed_acked: usize,
    pub new_vmk: VaultMasterKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncompleteVaultRotation {
    pub rekeyed_items: usize,
    pub rekeyed_revisions_count: usize,
    pub pending_outbox: usize,
    pub applied_count: usize,
    pub conflict_count: usize,
    pub failed_count: usize,
    pub retried_count: usize,
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub wrapped_vmk_by_recovery: String,
    pub recovery_key_mnemonic: String,
    pub recovery_key_base32: String,
    pub new_vmk: VaultMasterKey,
    pub cause: Option<String>,
}

impl std::fmt::Display for IncompleteVaultRotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "incomplete_remote_rotation: local and remote vault credentials rotated, but remote item rekey push is incomplete (rekeyed_items: {}, rekeyed_revisions: {}, applied: {}, conflicts: {}, failed: {}, retried: {}, pending_outbox: {}); rekey mutations remain queued in outbox, sync to complete remote rotation",
            self.rekeyed_items,
            self.rekeyed_revisions_count,
            self.applied_count,
            self.conflict_count,
            self.failed_count,
            self.retried_count,
            self.pending_outbox,
        )?;
        if let Some(ref cause) = self.cause {
            write!(f, "; push_error: {cause}")?;
        }
        Ok(())
    }
}

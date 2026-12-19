use std::str::FromStr;
use typica_model::{
    AiIndexPolicy, AiIndexStatus, ConfigEntry, EncryptionMode, Folder, Item, ItemDetail, ItemKind,
    ItemLinkNeighbor, ItemRevision, LinkType, LinkedItemSummary, Tag, TagSummary,
};
use typica_storage::{GraphEdge, GraphNode, GraphSnapshot, LocalSearchHit};
use typica_sync::{
    AiGlobalPolicy, AiIndexStatusResponse, AiReindexResponse, IncompleteVaultRotation,
    RemoteSearchHit, RemoteSearchMode, RemoteSearchResponse, VaultRotationReport,
};

use crate::keymap::FfiKeymapMode;
use crate::theme::FfiResolvedTheme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiItemKind {
    Markdown,
    Plaintext,
    Link,
    Html,
    Json,
    Jsonl,
    Xml,
    Image,
    Audio,
    Video,
    File,
}

impl From<ItemKind> for FfiItemKind {
    fn from(kind: ItemKind) -> Self {
        match kind {
            ItemKind::Markdown => Self::Markdown,
            ItemKind::Plaintext => Self::Plaintext,
            ItemKind::Link => Self::Link,
            ItemKind::Html => Self::Html,
            ItemKind::Json => Self::Json,
            ItemKind::Jsonl => Self::Jsonl,
            ItemKind::Xml => Self::Xml,
            ItemKind::Image => Self::Image,
            ItemKind::Audio => Self::Audio,
            ItemKind::Video => Self::Video,
            ItemKind::File => Self::File,
        }
    }
}

impl From<FfiItemKind> for ItemKind {
    fn from(kind: FfiItemKind) -> Self {
        match kind {
            FfiItemKind::Markdown => Self::Markdown,
            FfiItemKind::Plaintext => Self::Plaintext,
            FfiItemKind::Link => Self::Link,
            FfiItemKind::Html => Self::Html,
            FfiItemKind::Json => Self::Json,
            FfiItemKind::Jsonl => Self::Jsonl,
            FfiItemKind::Xml => Self::Xml,
            FfiItemKind::Image => Self::Image,
            FfiItemKind::Audio => Self::Audio,
            FfiItemKind::Video => Self::Video,
            FfiItemKind::File => Self::File,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiEncryptionMode {
    None,
    E2eeV1,
}

impl From<EncryptionMode> for FfiEncryptionMode {
    fn from(mode: EncryptionMode) -> Self {
        match mode {
            EncryptionMode::None => Self::None,
            EncryptionMode::E2eeV1 => Self::E2eeV1,
        }
    }
}

impl From<FfiEncryptionMode> for EncryptionMode {
    fn from(mode: FfiEncryptionMode) -> Self {
        match mode {
            FfiEncryptionMode::None => Self::None,
            FfiEncryptionMode::E2eeV1 => Self::E2eeV1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiLinkType {
    Reference,
    Embed,
}

impl From<LinkType> for FfiLinkType {
    fn from(link_type: LinkType) -> Self {
        match link_type {
            LinkType::Reference => Self::Reference,
            LinkType::Embed => Self::Embed,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItem {
    pub id: String,
    pub kind: FfiItemKind,
    pub mime_type: String,
    pub title: String,
    pub content_inline: Option<String>,
    pub blob_sha256: Option<String>,
    pub folder_id: Option<String>,
    pub encryption_mode: FfiEncryptionMode,
    pub decryption_locked: bool,
    pub pinned: bool,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl FfiItem {
    pub fn from_model(
        item: Item,
        decrypted_title: Option<String>,
        decrypted_content: Option<Option<String>>,
        decryption_locked: bool,
    ) -> Self {
        Self {
            id: item.id,
            kind: item.kind.into(),
            mime_type: item.mime_type,
            title: decrypted_title.unwrap_or(item.title),
            content_inline: decrypted_content.unwrap_or(item.content_inline),
            blob_sha256: item.blob_sha256,
            folder_id: item.folder_id,
            encryption_mode: item.encryption_mode.into(),
            decryption_locked,
            pinned: item.pinned,
            revision: item.revision,
            created_at: item.created_at,
            updated_at: item.updated_at,
            deleted_at: item.deleted_at,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTagSummary {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
}

impl From<TagSummary> for FfiTagSummary {
    fn from(tag: TagSummary) -> Self {
        Self {
            id: tag.id,
            name: tag.name,
            color: tag.color,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiLinkedItemSummary {
    pub id: String,
    pub title: String,
    pub kind: FfiItemKind,
    pub folder_id: Option<String>,
    pub updated_at: i64,
}

impl From<LinkedItemSummary> for FfiLinkedItemSummary {
    fn from(item: LinkedItemSummary) -> Self {
        Self {
            id: item.id,
            title: item.title,
            kind: item.kind.into(),
            folder_id: item.folder_id,
            updated_at: item.updated_at,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemLinkNeighbor {
    pub item: FfiLinkedItemSummary,
    pub link_type: FfiLinkType,
    pub context_snippet: Option<String>,
}

impl From<ItemLinkNeighbor> for FfiItemLinkNeighbor {
    fn from(neighbor: ItemLinkNeighbor) -> Self {
        Self {
            item: neighbor.item.into(),
            link_type: neighbor.link_type.into(),
            context_snippet: neighbor.context_snippet,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemDetail {
    pub item: FfiItem,
    pub tags: Vec<FfiTagSummary>,
    pub backlinks: Vec<FfiItemLinkNeighbor>,
    pub outgoing_links: Vec<FfiItemLinkNeighbor>,
}

impl FfiItemDetail {
    pub fn from_model(
        detail: ItemDetail,
        decrypted_title: Option<String>,
        decrypted_content: Option<Option<String>>,
        decryption_locked: bool,
    ) -> Self {
        Self {
            item: FfiItem::from_model(
                detail.item,
                decrypted_title,
                decrypted_content,
                decryption_locked,
            ),
            tags: detail.tags.into_iter().map(Into::into).collect(),
            backlinks: detail.backlinks.into_iter().map(Into::into).collect(),
            outgoing_links: detail.outgoing_links.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemRevision {
    pub item_id: String,
    pub revision: u64,
    pub actor: String,
    pub title: String,
    pub content_inline: Option<String>,
    pub created_at: i64,
}

impl From<ItemRevision> for FfiItemRevision {
    fn from(rev: ItemRevision) -> Self {
        Self {
            item_id: rev.item_id,
            revision: rev.revision,
            actor: rev.actor,
            title: rev.title,
            content_inline: rev.content_inline,
            created_at: rev.created_at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Enum)]
pub enum FfiFolderAiPolicy {
    #[default]
    Inherit,
    Enabled,
    Disabled,
}

impl From<AiIndexPolicy> for FfiFolderAiPolicy {
    fn from(policy: AiIndexPolicy) -> Self {
        match policy {
            AiIndexPolicy::Inherit => Self::Inherit,
            AiIndexPolicy::Enabled => Self::Enabled,
            AiIndexPolicy::Disabled => Self::Disabled,
        }
    }
}

impl From<FfiFolderAiPolicy> for AiIndexPolicy {
    fn from(policy: FfiFolderAiPolicy) -> Self {
        match policy {
            FfiFolderAiPolicy::Inherit => Self::Inherit,
            FfiFolderAiPolicy::Enabled => Self::Enabled,
            FfiFolderAiPolicy::Disabled => Self::Disabled,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiFolder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    pub sort_order: i64,
    pub is_vault: bool,
    pub ai_index_policy: FfiFolderAiPolicy,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl From<Folder> for FfiFolder {
    fn from(f: Folder) -> Self {
        Self {
            id: f.id,
            parent_id: f.parent_id,
            name: f.name,
            icon: f.icon,
            sort_order: f.sort_order,
            is_vault: f.is_vault,
            ai_index_policy: f.ai_index_policy.into(),
            created_at: f.created_at,
            updated_at: f.updated_at,
            deleted_at: f.deleted_at,
        }
    }
}

#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct FfiFolderPatch {
    pub name: Option<String>,
    pub parent_id: Option<String>,
    pub clear_parent: bool,
    pub icon: Option<String>,
    pub clear_icon: bool,
    pub sort_order: Option<i64>,
    pub ai_index_policy: Option<FfiFolderAiPolicy>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTag {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
}

impl From<Tag> for FfiTag {
    fn from(t: Tag) -> Self {
        Self {
            id: t.id,
            name: t.name,
            color: t.color,
            created_at: t.created_at,
            deleted_at: t.deleted_at,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemFilter {
    pub folder_id: Option<String>,
    pub kind: Option<FfiItemKind>,
    pub pinned_only: bool,
    pub archived: Option<bool>,
    pub include_deleted: bool,
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemCreate {
    pub id: Option<String>,
    pub kind: FfiItemKind,
    pub title: String,
    pub content_inline: Option<String>,
    pub folder_id: Option<String>,
    pub tag_names: Vec<String>,
    pub pinned: bool,
    pub encrypt: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiItemPatch {
    pub title: Option<String>,
    pub content_inline: Option<String>,
    pub clear_content: bool,
    pub folder_id: Option<String>,
    pub clear_folder: bool,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    pub tag_names: Option<Vec<String>>,
    pub base_revision: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSearchHit {
    pub item_id: String,
    pub title: String,
    pub kind: FfiItemKind,
    pub folder_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub from_vault: bool,
}

impl From<LocalSearchHit> for FfiSearchHit {
    fn from(hit: LocalSearchHit) -> Self {
        Self {
            item_id: hit.item_id,
            title: hit.title,
            kind: hit.kind.into(),
            folder_id: hit.folder_id,
            snippet: hit.snippet,
            score: hit.score,
            from_vault: hit.encryption_mode == EncryptionMode::E2eeV1,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSyncConfig {
    pub base_url: String,
    pub bearer_token: Option<String>,
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSyncReport {
    pub pulled_changes: u64,
    pub pushed_acked: u64,
    pub pushed_rejected: u64,
    pub last_synced_seq: u64,
    pub outbox_pending: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiWatchReport {
    pub events_received: u64,
    pub pulls_run: u64,
    pub pushes_run: u64,
    pub reconnects: u64,
    pub last_synced_seq: u64,
    pub stop_reason: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiVaultSetupResult {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub recovery_key_mnemonic: String,
    pub recovery_key_base32: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiVaultRotationResult {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub recovery_key_mnemonic: String,
    pub recovery_key_base32: String,
    pub rekeyed_items: u64,
    pub rekeyed_revisions_count: u64,
    pub synced_remote: bool,
    pub pushed_acked: u64,
    pub pending_outbox: u64,
    pub incomplete_remote_rotation: bool,
    pub push_error: Option<String>,
}

impl From<VaultRotationReport> for FfiVaultRotationResult {
    fn from(report: VaultRotationReport) -> Self {
        Self {
            vault_kdf_salt: report.vault_kdf_salt,
            vault_key_check: report.vault_key_check,
            recovery_key_mnemonic: report.recovery_key_mnemonic,
            recovery_key_base32: report.recovery_key_base32,
            rekeyed_items: report.rekeyed_items as u64,
            rekeyed_revisions_count: report.rekeyed_revisions_count as u64,
            synced_remote: report.synced_remote,
            pushed_acked: report.pushed_acked as u64,
            pending_outbox: 0,
            incomplete_remote_rotation: false,
            push_error: None,
        }
    }
}

impl From<IncompleteVaultRotation> for FfiVaultRotationResult {
    fn from(info: IncompleteVaultRotation) -> Self {
        let push_error = Some(info.to_string());
        Self {
            vault_kdf_salt: info.vault_kdf_salt,
            vault_key_check: info.vault_key_check,
            recovery_key_mnemonic: info.recovery_key_mnemonic,
            recovery_key_base32: info.recovery_key_base32,
            rekeyed_items: info.rekeyed_items as u64,
            rekeyed_revisions_count: info.rekeyed_revisions_count as u64,
            synced_remote: false,
            pushed_acked: info.applied_count as u64,
            pending_outbox: info.pending_outbox as u64,
            incomplete_remote_rotation: true,
            push_error,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiColdStartSnapshot {
    pub last_open_item_id: Option<String>,
    pub last_open_item: Option<FfiItemDetail>,
    pub recent_items: Vec<FfiItem>,
    pub folders: Vec<FfiFolder>,
    pub tags: Vec<FfiTag>,
    pub theme: FfiResolvedTheme,
    pub keymap_mode: FfiKeymapMode,
    pub vault_configured: bool,
    pub vault_unlocked: bool,
    pub pin_configured: bool,
    pub outbox_pending: u64,
    pub last_synced_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAiIndexStatus {
    Disabled,
    Pending,
    Indexed,
    Failed,
}

impl From<AiIndexStatus> for FfiAiIndexStatus {
    fn from(status: AiIndexStatus) -> Self {
        match status {
            AiIndexStatus::Disabled => Self::Disabled,
            AiIndexStatus::Pending => Self::Pending,
            AiIndexStatus::Indexed => Self::Indexed,
            AiIndexStatus::Failed => Self::Failed,
        }
    }
}

impl From<FfiAiIndexStatus> for AiIndexStatus {
    fn from(status: FfiAiIndexStatus) -> Self {
        match status {
            FfiAiIndexStatus::Disabled => Self::Disabled,
            FfiAiIndexStatus::Pending => Self::Pending,
            FfiAiIndexStatus::Indexed => Self::Indexed,
            FfiAiIndexStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiGraphNode {
    pub id: String,
    pub title: String,
    pub kind: FfiItemKind,
    pub folder_id: Option<String>,
    pub pinned: bool,
    pub updated_at: i64,
    pub from_vault: bool,
}

impl From<GraphNode> for FfiGraphNode {
    fn from(node: GraphNode) -> Self {
        Self {
            id: node.id,
            title: node.title,
            kind: node.kind.into(),
            folder_id: node.folder_id,
            pinned: node.pinned,
            updated_at: node.updated_at,
            from_vault: node.from_vault,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiGraphEdge {
    pub source: String,
    pub target: String,
    pub link_type: FfiLinkType,
    pub context_snippet: Option<String>,
}

impl From<GraphEdge> for FfiGraphEdge {
    fn from(edge: GraphEdge) -> Self {
        Self {
            source: edge.source,
            target: edge.target,
            link_type: edge.link_type.into(),
            context_snippet: edge.context_snippet,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiGraphSnapshot {
    pub nodes: Vec<FfiGraphNode>,
    pub edges: Vec<FfiGraphEdge>,
}

impl From<GraphSnapshot> for FfiGraphSnapshot {
    fn from(snapshot: GraphSnapshot) -> Self {
        Self {
            nodes: snapshot.nodes.into_iter().map(Into::into).collect(),
            edges: snapshot.edges.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Enum)]
pub enum FfiRemoteSearchMode {
    Fts,
    Semantic,
    #[default]
    Hybrid,
}

impl From<RemoteSearchMode> for FfiRemoteSearchMode {
    fn from(mode: RemoteSearchMode) -> Self {
        match mode {
            RemoteSearchMode::Fts => Self::Fts,
            RemoteSearchMode::Semantic => Self::Semantic,
            RemoteSearchMode::Hybrid => Self::Hybrid,
        }
    }
}

impl From<FfiRemoteSearchMode> for RemoteSearchMode {
    fn from(mode: FfiRemoteSearchMode) -> Self {
        match mode {
            FfiRemoteSearchMode::Fts => Self::Fts,
            FfiRemoteSearchMode::Semantic => Self::Semantic,
            FfiRemoteSearchMode::Hybrid => Self::Hybrid,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiRemoteSearchHit {
    pub item_id: String,
    pub title: String,
    pub kind: FfiItemKind,
    pub mime_type: String,
    pub folder_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub fts_rank: Option<u32>,
    pub vector_rank: Option<u32>,
    pub vector_score: Option<f64>,
    pub tags: Vec<String>,
    pub from_vault: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<RemoteSearchHit> for FfiRemoteSearchHit {
    fn from(hit: RemoteSearchHit) -> Self {
        Self {
            item_id: hit.item_id,
            title: hit.title,
            kind: hit.kind.into(),
            mime_type: hit.mime_type,
            folder_id: hit.folder_id,
            snippet: hit.snippet,
            score: hit.score,
            fts_rank: hit.fts_rank,
            vector_rank: hit.vector_rank,
            vector_score: hit.vector_score,
            tags: hit.tags,
            from_vault: false,
            created_at: hit.created_at,
            updated_at: hit.updated_at,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiRemoteSearchResult {
    pub query: String,
    pub mode_requested: FfiRemoteSearchMode,
    pub mode_used: String,
    pub degraded: bool,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
    pub results: Vec<FfiRemoteSearchHit>,
}

impl From<RemoteSearchResponse> for FfiRemoteSearchResult {
    fn from(resp: RemoteSearchResponse) -> Self {
        let mode_requested = RemoteSearchMode::from_str(&resp.mode_requested)
            .unwrap_or_default()
            .into();
        Self {
            query: resp.query,
            mode_requested,
            mode_used: resp.mode_used,
            degraded: resp.degraded,
            total: resp.total as u64,
            limit: resp.limit.min(u32::MAX as usize) as u32,
            offset: resp.offset.min(u32::MAX as usize) as u32,
            results: resp.results.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAiIndexStatusResult {
    pub item_id: String,
    pub ai_index_status: FfiAiIndexStatus,
    pub ai_enabled: bool,
    pub policy_reason: Option<String>,
    pub revision: u64,
    pub updated_at: i64,
}

impl From<AiIndexStatusResponse> for FfiAiIndexStatusResult {
    fn from(resp: AiIndexStatusResponse) -> Self {
        Self {
            item_id: resp.item_id,
            ai_index_status: resp.ai_index_status.into(),
            ai_enabled: resp.ai_enabled,
            policy_reason: resp.policy_reason,
            revision: resp.revision,
            updated_at: resp.updated_at,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAiReindexResult {
    pub item_id: String,
    pub queued: bool,
    pub ai_index_status: FfiAiIndexStatus,
    pub reason: Option<String>,
}

impl From<AiReindexResponse> for FfiAiReindexResult {
    fn from(resp: AiReindexResponse) -> Self {
        Self {
            item_id: resp.item_id,
            queued: resp.queued,
            ai_index_status: resp.ai_index_status.into(),
            reason: resp.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiConfigEntry {
    pub key: String,
    pub value_json: String,
    pub revision: u64,
    pub updated_at: i64,
}

impl TryFrom<ConfigEntry> for FfiConfigEntry {
    type Error = serde_json::Error;

    fn try_from(entry: ConfigEntry) -> Result<Self, Self::Error> {
        Ok(Self {
            key: entry.key,
            value_json: serde_json::to_string(&entry.value)?,
            revision: entry.revision,
            updated_at: entry.updated_at,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAiGlobalPolicy {
    pub key: String,
    pub enabled: bool,
    pub configured: bool,
    pub revision: Option<u64>,
    pub updated_at: Option<i64>,
}

impl From<AiGlobalPolicy> for FfiAiGlobalPolicy {
    fn from(policy: AiGlobalPolicy) -> Self {
        Self {
            key: policy.key,
            enabled: policy.enabled,
            configured: policy.configured,
            revision: policy.revision,
            updated_at: policy.updated_at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiExportFormat {
    Markdown,
    Raw,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiExportedItem {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub text_preview: Option<String>,
}

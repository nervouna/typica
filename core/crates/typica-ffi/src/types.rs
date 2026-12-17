use typica_model::{
    EncryptionMode, Folder, Item, ItemDetail, ItemKind, ItemLinkNeighbor, ItemRevision, LinkType,
    LinkedItemSummary, Tag, TagSummary,
};
use typica_storage::LocalSearchHit;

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

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiFolder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    pub sort_order: i64,
    pub is_vault: bool,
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
            created_at: f.created_at,
            updated_at: f.updated_at,
            deleted_at: f.deleted_at,
        }
    }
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

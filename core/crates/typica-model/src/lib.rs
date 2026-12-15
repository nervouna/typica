use serde::de::Unexpected;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

pub const MAX_INLINE_CONTENT_BYTES: usize = 256 * 1024;
pub const ENCRYPTED_TITLE_PLACEHOLDER: &str = "[Encrypted]";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ModelError {
    #[error("invalid item kind: {0}")]
    InvalidItemKind(String),
    #[error("invalid encryption mode: {0}")]
    InvalidEncryptionMode(String),
    #[error("invalid ai index status: {0}")]
    InvalidAiIndexStatus(String),
    #[error("invalid ai index policy: {0}")]
    InvalidAiIndexPolicy(String),
    #[error("invalid link type: {0}")]
    InvalidLinkType(String),
    #[error("invalid sync entity type: {0}")]
    InvalidSyncEntityType(String),
    #[error("invalid sync operation: {0}")]
    InvalidSyncOp(String),
    #[error("invalid sha256 digest: {0}")]
    InvalidSha256(String),
    #[error("inline content exceeds {max_bytes} bytes limit (actual: {actual_bytes})")]
    InlineContentTooLarge {
        max_bytes: usize,
        actual_bytes: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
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

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Plaintext => "plaintext",
            Self::Link => "link",
            Self::Html => "html",
            Self::Json => "json",
            Self::Jsonl => "jsonl",
            Self::Xml => "xml",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::File => "file",
        }
    }

    pub fn default_mime_type(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown",
            Self::Plaintext => "text/plain",
            Self::Link => "application/vnd.typica.link+json",
            Self::Html => "text/html",
            Self::Json => "application/json",
            Self::Jsonl => "application/x-ndjson",
            Self::Xml => "application/xml",
            Self::Image => "image/png",
            Self::Audio => "audio/mpeg",
            Self::Video => "video/mp4",
            Self::File => "application/octet-stream",
        }
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemKind {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "markdown" => Ok(Self::Markdown),
            "plaintext" => Ok(Self::Plaintext),
            "link" => Ok(Self::Link),
            "html" => Ok(Self::Html),
            "json" => Ok(Self::Json),
            "jsonl" => Ok(Self::Jsonl),
            "xml" => Ok(Self::Xml),
            "image" => Ok(Self::Image),
            "audio" => Ok(Self::Audio),
            "video" => Ok(Self::Video),
            "file" => Ok(Self::File),
            _ => Err(ModelError::InvalidItemKind(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum EncryptionMode {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "e2ee_v1")]
    E2eeV1,
}

impl EncryptionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::E2eeV1 => "e2ee_v1",
        }
    }

    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::E2eeV1)
    }
}

impl fmt::Display for EncryptionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EncryptionMode {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self::None),
            "e2ee_v1" => Ok(Self::E2eeV1),
            _ => Err(ModelError::InvalidEncryptionMode(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiIndexStatus {
    Disabled,
    #[default]
    Pending,
    Indexed,
    Failed,
}

impl AiIndexStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Pending => "pending",
            Self::Indexed => "indexed",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for AiIndexStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AiIndexStatus {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "disabled" => Ok(Self::Disabled),
            "pending" => Ok(Self::Pending),
            "indexed" => Ok(Self::Indexed),
            "failed" => Ok(Self::Failed),
            _ => Err(ModelError::InvalidAiIndexStatus(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiIndexPolicy {
    #[default]
    Inherit,
    Enabled,
    Disabled,
}

impl AiIndexPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }
}

impl fmt::Display for AiIndexPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AiIndexPolicy {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "inherit" => Ok(Self::Inherit),
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            _ => Err(ModelError::InvalidAiIndexPolicy(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkType {
    #[default]
    Reference,
    Embed,
}

impl LinkType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Embed => "embed",
        }
    }
}

impl fmt::Display for LinkType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LinkType {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "reference" => Ok(Self::Reference),
            "embed" => Ok(Self::Embed),
            _ => Err(ModelError::InvalidLinkType(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncEntityType {
    Item,
    Folder,
    Tag,
    Config,
}

impl SyncEntityType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Folder => "folder",
            Self::Tag => "tag",
            Self::Config => "config",
        }
    }
}

impl fmt::Display for SyncEntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SyncEntityType {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "item" => Ok(Self::Item),
            "folder" => Ok(Self::Folder),
            "tag" => Ok(Self::Tag),
            "config" => Ok(Self::Config),
            _ => Err(ModelError::InvalidSyncEntityType(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOp {
    Upsert,
    Delete,
}

impl SyncOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "upsert",
            Self::Delete => "delete",
        }
    }
}

impl fmt::Display for SyncOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SyncOp {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "upsert" => Ok(Self::Upsert),
            "delete" => Ok(Self::Delete),
            _ => Err(ModelError::InvalidSyncOp(s.to_owned())),
        }
    }
}

fn default_json_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BoolOrInt {
    Bool(bool),
    Int(i64),
}

impl BoolOrInt {
    fn into_bool<E: serde::de::Error>(self) -> Result<bool, E> {
        match self {
            Self::Bool(b) => Ok(b),
            Self::Int(0) => Ok(false),
            Self::Int(1) => Ok(true),
            Self::Int(v) => Err(E::invalid_value(
                Unexpected::Signed(v),
                &"a boolean or integer 0/1",
            )),
        }
    }
}

fn deserialize_bool_or_int<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    BoolOrInt::deserialize(deserializer)?.into_bool()
}

fn deserialize_opt_bool_or_int<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<BoolOrInt>::deserialize(deserializer)? {
        Some(v) => Ok(Some(v.into_bool()?)),
        None => Ok(None),
    }
}

pub mod patch_option {
    use super::*;

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Some(Option::deserialize(deserializer)?))
    }

    pub fn serialize<T, S>(value: &Option<Option<T>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        match value {
            Some(Some(inner)) => serializer.serialize_some(inner),
            Some(None) | None => serializer.serialize_none(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    pub kind: ItemKind,
    pub mime_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content_inline: Option<String>,
    #[serde(default)]
    pub blob_sha256: Option<String>,
    #[serde(default)]
    pub blob_url: Option<String>,
    #[serde(default)]
    pub byte_size: u64,
    #[serde(default = "default_json_object")]
    pub metadata: serde_json::Value,
    #[serde(default)]
    pub extracted_text: Option<String>,
    #[serde(default)]
    pub encryption_mode: EncryptionMode,
    #[serde(default)]
    pub encryption_meta: Option<serde_json::Value>,
    #[serde(default)]
    pub ai_index_status: AiIndexStatus,
    pub revision: u64,
    #[serde(default, deserialize_with = "deserialize_bool_or_int")]
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub deleted_at: Option<i64>,
}

impl Item {
    pub fn validate_inline_size(&self) -> Result<(), ModelError> {
        if let Some(content) = &self.content_inline {
            let actual_bytes = content.len();
            if actual_bytes > MAX_INLINE_CONTENT_BYTES {
                return Err(ModelError::InlineContentTooLarge {
                    max_bytes: MAX_INLINE_CONTENT_BYTES,
                    actual_bytes,
                });
            }
        }
        Ok(())
    }

    pub fn is_encrypted(&self) -> bool {
        self.encryption_mode.is_encrypted()
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedItemSummary {
    pub id: String,
    pub title: String,
    pub kind: ItemKind,
    #[serde(default)]
    pub folder_id: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemLinkNeighbor {
    pub source_item_id: String,
    pub target_item_id: String,
    #[serde(default)]
    pub link_type: LinkType,
    #[serde(default)]
    pub context_snippet: Option<String>,
    pub item: LinkedItemSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: Item,
    #[serde(default)]
    pub tags: Vec<TagSummary>,
    #[serde(default)]
    pub backlinks: Vec<ItemLinkNeighbor>,
    #[serde(default)]
    pub outgoing_links: Vec<ItemLinkNeighbor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    pub kind: ItemKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_inline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text: Option<String>,
    #[serde(default)]
    pub encryption_mode: EncryptionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption_meta: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_index_status: Option<AiIndexStatus>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_bool_or_int",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemPatch {
    pub base_revision: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub folder_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ItemKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub content_inline: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub blob_sha256: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub extracted_text: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption_mode: Option<EncryptionMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub encryption_meta: Option<Option<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_index_status: Option<AiIndexStatus>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_bool_or_int",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default, deserialize_with = "deserialize_bool_or_int")]
    pub is_vault: bool,
    #[serde(default)]
    pub ai_index_policy: AiIndexPolicy,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub deleted_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub parent_id: Option<Option<String>>,
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub icon: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i64>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_bool_or_int",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_vault: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_index_policy: Option<AiIndexPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderPatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub parent_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "patch_option"
    )]
    pub icon: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i64>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_bool_or_int",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_vault: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_index_policy: Option<AiIndexPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub deleted_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemLink {
    pub source_item_id: String,
    pub target_item_id: String,
    #[serde(default)]
    pub link_type: LinkType,
    #[serde(default)]
    pub context_snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRevision {
    pub id: String,
    pub item_id: String,
    pub revision: u64,
    #[serde(default)]
    pub kind: Option<ItemKind>,
    #[serde(default)]
    pub mime_type: Option<String>,
    pub title: String,
    #[serde(default)]
    pub content_inline: Option<String>,
    #[serde(default)]
    pub blob_sha256: Option<String>,
    #[serde(default = "default_json_object")]
    pub metadata: serde_json::Value,
    #[serde(default)]
    pub encryption_mode: EncryptionMode,
    #[serde(default)]
    pub encryption_meta: Option<serde_json::Value>,
    pub actor: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMeta {
    pub sha256: String,
    pub r2_key: String,
    pub mime_type: String,
    pub byte_size: u64,
    #[serde(default, deserialize_with = "deserialize_bool_or_int")]
    pub is_encrypted: bool,
    #[serde(default)]
    pub thumb_r2_key: Option<String>,
    pub created_at: i64,
}

impl BlobMeta {
    pub fn is_valid_sha256(sha256: &str) -> bool {
        sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    pub fn r2_key_for_sha256(sha256: &str) -> Result<String, ModelError> {
        if !Self::is_valid_sha256(sha256) {
            return Err(ModelError::InvalidSha256(sha256.to_owned()));
        }
        Ok(format!(
            "blobs/{}/{}/{}",
            &sha256[0..2],
            &sha256[2..4],
            sha256
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigEntry {
    pub key: String,
    pub value: serde_json::Value,
    pub revision: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncLogEntry {
    pub seq: u64,
    pub entity_type: SyncEntityType,
    pub entity_id: String,
    pub op: SyncOp,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushMutation {
    pub client_mutation_id: String,
    pub entity_type: SyncEntityType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub op: SyncOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<u64>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_bool_or_int",
        skip_serializing_if = "Option::is_none"
    )]
    pub permanent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SyncDeltaEntities {
    #[serde(default)]
    pub items: Vec<ItemDetail>,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub config: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncDeltaResponse {
    pub since_seq: u64,
    pub latest_seq: u64,
    pub has_more: bool,
    #[serde(default)]
    pub entries: Vec<SyncLogEntry>,
    pub entities: SyncDeltaEntities,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushRequest {
    pub mutations: Vec<PushMutation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushResponse {
    #[serde(default)]
    pub results: Vec<serde_json::Value>,
    #[serde(default)]
    pub conflicts: Vec<serde_json::Value>,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultParams {
    pub configured: bool,
    #[serde(default)]
    pub vault_kdf_salt: Option<String>,
    #[serde(default)]
    pub vault_key_check: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicShare {
    pub slug: String,
    pub item_id: String,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default = "default_true", deserialize_with = "deserialize_bool_or_int")]
    pub allow_download: bool,
    pub created_at: i64,
    #[serde(default)]
    pub revoked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_url: Option<String>,
}

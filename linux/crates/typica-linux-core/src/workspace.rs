use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use typica_crypto::{
    DecryptedItemData, EncryptedItemData, EncryptionMeta, KdfParams, RecoveryKey, VaultMasterKey,
    decrypt_inline_item, decrypt_item_blob, derive_vault_master_key, encrypt_inline_item, hash_pin,
    setup_vault_credentials, unwrap_conflict_copy_dek, unwrap_dek, unwrap_vmk_with_recovery_key,
    verify_pin, verify_vault_key_check,
};
use typica_formats::{
    MarkdownDocument, build_export_json_value, extension_for_item, extract_links_from_text,
    is_text_item_kind, is_text_preview_eligible, render_markdown_export, sanitize_export_filename,
};
use typica_keymap::{CommandId, CommandInvocation, KeymapMode};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Folder,
    FolderCreate, FolderPatch, Item, ItemCreate, ItemDetail, ItemKind, ItemLink, ItemLinkNeighbor,
    ItemPatch, ItemRevision, PushMutation, SyncEntityType, SyncOp, Tag, TagSummary,
};
use typica_storage::{
    BlobCache, DateFilterField, GraphSnapshot, ItemFilter, LocalSearchHit, LocalSearchQuery,
    Storage, StorageError, VaultSearchIndex, VaultTransitionOptions,
};
use typica_sync::{
    AiIndexStatusResponse, AiReindexResponse, DeltaPullReport, RemoteSearchRequest,
    RemoteSearchResponse, SYNC_STATE_VAULT_WRAPPED_RECOVERY, SyncClientConfig, SyncEngine,
    SyncEngineConfig, SyncError, SyncHttpClient, SyncNotification, WatchOptions, WatchStopReason,
    rotate_vault_local, rotate_vault_with_remote_sync,
};
use typica_theme::{ResolvedTheme, ThemeRegistry, builtin_presets, resolve_custom_theme_json};
use zeroize::Zeroize;

use crate::auth::{
    AuthHttpClient, AuthSessionResponse, ChangePasswordRequest, ChangePasswordResponse,
    EndpointValidator, PasskeyRecord, PinRateLimitState, RevokePasskeyResponse, VaultSetupOutput,
};
use crate::config::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiGlobalPolicyLoadRunner, AiGlobalPolicyLoadTicket,
    AiGlobalPolicyOutcome, AiGlobalPolicyUpdateRunner, AiGlobalPolicyUpdateTicket,
    ConfigConflictInput, ConfigConflictNotice, ConfigEntry, ConfigFetchExecution,
    ConfigLoadOutcome, ConfigLoadRunner, ConfigLoadTicket, ConfigSaveExecution, ConfigSaveOutcome,
    ConfigSaveRunner, ConfigSaveTicket, KEYMAP_MODE_CONFIG_KEY, KEYMAP_OVERRIDES_CONFIG_KEY,
    LEGACY_KEYMAP_MODE_CONFIG_KEY, WorkspaceConfigState, validate_config_key,
    validate_keymap_config_value,
};
use crate::error::LinuxCoreError;
use crate::keymap::{
    list_sensitive_remote_keymap_commands, validate_keymap_overrides_json,
    validate_remote_keymap_overrides_json,
};
use crate::keyring::{
    KEYRING_ACCOUNT_LOCAL_PIN, KEYRING_ACCOUNT_SYNC_TOKEN, KEYRING_ACCOUNT_VAULT_PASSPHRASE,
    SecretKeyring,
};
use crate::layout::{
    AdaptiveLayoutState, DraftConflict, DraftResolution, FocusPane, SplitOrientation,
    VimSearchDirection, indent_text_lines, insert_markdown_link, outdent_text_lines,
    toggle_markdown_bold, toggle_markdown_code, toggle_markdown_italic,
};
pub use crate::layout::{
    EditorFindReplaceState, EditorMatchRange, EditorPresentationMode, compute_editor_find_matches,
};
use crate::search_graph_ai::{
    AiIndexState, AiReindexRunner, AiReindexTicket, AiStatusRunner, AiStatusTicket,
    DirectAiReindexRunner, DirectAiStatusRunner, GraphLoadRunner, GraphLoadTicket, GraphOutcome,
    GraphResolveRunner, GraphResolveTicket, GraphState, RemoteGraphRunner, RemoteSearchRunner,
    SearchBeginParams, SearchMode, SearchOutcome, SearchRunner, SearchState, SearchTicket,
    normalize_folder_id, sanitize_error,
};
use crate::shares::{
    CreatePublicShareRequest, PublicShareRecord, PublicShareState, RevokePublicShareResponse,
    ShareCreateTicket, ShareHttpClient, ShareLoadTicket, ShareRevokeTicket, ShareSyncContext,
    resolve_share_url,
};
use crate::theme_css::{ThemeStudioDraft, generate_gtk_css};
use crate::tokens::{
    AuthTokenRecord, CreateAuthTokenRequest, CreatedAuthTokenResponse, PasskeyLoadTicket,
    PasskeyManagementState, PasskeyRevokeTicket, PasswordChangeTicket, PasswordRotationState,
    RevokeAuthTokenResponse, TokenCreateTicket, TokenLoadTicket, TokenManagementState,
    TokenRevokeTicket,
};

const SYNC_STATE_LAST_OPEN_ITEM: &str = "last_open_item_id";
const SYNC_STATE_VAULT_SALT: &str = "vault_kdf_salt";
const SYNC_STATE_VAULT_CHECK: &str = "vault_key_check";
const LEGACY_SYNC_STATE_VAULT_WRAPPED_RECOVERY: &str = "vault_wrapped_vmk_recovery";
const SYNC_STATE_LOCAL_PIN_HASH: &str = "local_pin_hash";
const SYNC_STATE_PIN_RATE_LIMIT: &str = "local_pin_rate_limit";
const SYNC_STATE_AUTH_ENDPOINT: &str = "auth_endpoint_url";
const SYNC_STATE_AUTH_USERNAME: &str = "auth_username";
const SYNC_STATE_KEYMAP_APPROVAL: &str = "keymap_overrides_approval_state";
const DEFAULT_VAULT_KEY_ID: &str = "vk_1";

const CONFIG_THEME_ACTIVE: &str = "theme.active";
const CONFIG_THEME_CUSTOM_PREFIX: &str = "theme.custom.";
const CONFIG_KEYMAP_MODE: &str = KEYMAP_MODE_CONFIG_KEY;
const CONFIG_KEYMAP_OVERRIDES: &str = KEYMAP_OVERRIDES_CONFIG_KEY;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_uuid() -> Result<String, LinuxCoreError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

#[derive(Debug, Clone)]
pub struct ItemView {
    pub id: String,
    pub folder_id: Option<String>,
    pub kind: ItemKind,
    pub mime_type: String,
    pub title: String,
    pub content_inline: Option<String>,
    pub blob_sha256: Option<String>,
    pub byte_size: u64,
    pub encryption_mode: EncryptionMode,
    pub decryption_locked: bool,
    pub revision: u64,
    pub pinned: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ItemViewDetail {
    pub item: ItemView,
    pub tags: Vec<TagSummary>,
    pub backlinks: Vec<ItemLinkNeighbor>,
    pub outgoing_links: Vec<ItemLinkNeighbor>,
    pub decryption_locked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Markdown,
    Raw,
    Json,
}

impl ExportFormat {
    pub fn all() -> &'static [Self] {
        &[Self::Markdown, Self::Raw, Self::Json]
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Raw => "Original File",
            Self::Json => "JSON",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedItem {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub text_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRemoteKeymapOverrides {
    pub value_json: String,
    pub revision: u64,
    pub updated_at: i64,
    pub payload_digest: String,
    pub sensitive_commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct KeymapApprovalRecord {
    revision: u64,
    payload_digest: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PersistedKeymapApprovalState {
    approved: Option<KeymapApprovalRecord>,
    rejected: Option<KeymapApprovalRecord>,
    approved_overrides_json: Option<String>,
    active_overrides_locally_approved: bool,
    pending_local_save_payload_digest: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ColdStartSnapshot {
    pub last_open_item_id: Option<String>,
    pub last_open_item: Option<ItemViewDetail>,
    pub recent_items: Vec<ItemView>,
    pub folders: Vec<Folder>,
    pub tags: Vec<Tag>,
    pub active_theme: ResolvedTheme,
    pub keymap_mode: KeymapMode,
    pub keymap_overrides_json: Option<String>,
    pub keymap_overrides_locally_approved: bool,
    pub pending_remote_keymap_overrides: Option<PendingRemoteKeymapOverrides>,
    pub ai_global_policy: AiGlobalPolicy,
    pub vault_configured: bool,
    pub vault_unlocked: bool,
    pub pin_configured: bool,
    pub outbox_pending: u64,
    pub last_synced_seq: u64,
    pub cold_start_latency_ms: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterCriteria {
    pub folder_id: Option<String>,
    pub tag_name: Option<String>,
    pub pinned_only: bool,
    pub kind: Option<ItemKind>,
    pub include_deleted: bool,
    pub trash_only: bool,
}

impl FilterCriteria {
    pub fn normalized_folder_id(&self) -> Option<String> {
        normalize_folder_id(self.folder_id.as_deref())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxFolderPatch {
    pub name: Option<String>,
    pub parent_id: Option<String>,
    pub clear_parent: bool,
    pub icon: Option<String>,
    pub clear_icon: bool,
    pub sort_order: Option<i64>,
    pub ai_index_policy: Option<AiIndexPolicy>,
}

#[derive(Debug, Clone)]
pub struct LinuxItemCreate {
    pub title: String,
    pub kind: ItemKind,
    pub content_inline: Option<String>,
    pub folder_id: Option<String>,
    pub pinned: bool,
    pub tag_names: Vec<String>,
    pub encrypt: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LinuxItemPatch {
    pub base_revision: u64,
    pub title: Option<String>,
    pub content_inline: Option<String>,
    pub clear_content: bool,
    pub folder_id: Option<String>,
    pub clear_folder: bool,
    pub pinned: Option<bool>,
    pub tag_names: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct SyncConfiguration {
    pub base_url: String,
    pub bearer_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub pulled_changes: u64,
    pub pushed_acked: u64,
    pub pushed_rejected: u64,
    pub last_synced_seq: u64,
    pub outbox_pending: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchReport {
    pub events_received: u64,
    pub pulls_run: u64,
    pub pushes_run: u64,
    pub reconnects: u64,
    pub last_synced_seq: u64,
    pub stop_reason: String,
}

#[derive(Debug, Clone)]
pub struct WatchRunOutcome {
    pub report: WatchReport,
}

#[derive(Debug, Clone)]
pub struct SyncRunOutcome {
    pub pulled_changes: u64,
    pub pushed_acked: u64,
    pub pushed_rejected: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRotationOutcome {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub wrapped_vmk_by_recovery: String,
    pub recovery_words: Vec<String>,
    pub recovery_base32_grouped: String,
    pub rekeyed_items: u64,
    pub rekeyed_revisions_count: u64,
    pub synced_remote: bool,
    pub pushed_acked: u64,
    pub pending_outbox: u64,
    pub incomplete_remote_rotation: bool,
    pub push_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VaultRotationTicket {
    rotation_generation: u64,
    start_vault_lock_gen: u64,
    start_app_lock_gen: u64,
}

pub struct VaultRotationExecution {
    ticket: VaultRotationTicket,
    old_vmk: VaultMasterKey,
    new_vmk: Option<VaultMasterKey>,
    result: Result<VaultRotationOutcome, LinuxCoreError>,
    vault_rotation_in_progress: Arc<AtomicBool>,
    active_rotation_generation: Arc<AtomicU64>,
    armed: bool,
}

impl Drop for VaultRotationExecution {
    fn drop(&mut self) {
        if self.armed
            && self.active_rotation_generation.load(Ordering::SeqCst)
                == self.ticket.rotation_generation
        {
            self.vault_rotation_in_progress
                .store(false, Ordering::SeqCst);
        }
    }
}

pub struct LinuxVaultRotationRunner {
    ticket: VaultRotationTicket,
    engine: Option<SyncEngine>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    storage: Arc<Storage>,
    vault_rotation_in_progress: Arc<AtomicBool>,
    active_rotation_generation: Arc<AtomicU64>,
    old_vmk: VaultMasterKey,
    new_passphrase: String,
    actor: String,
    armed: bool,
}

impl Drop for LinuxVaultRotationRunner {
    fn drop(&mut self) {
        self.new_passphrase.zeroize();
        if self.armed
            && self.active_rotation_generation.load(Ordering::SeqCst)
                == self.ticket.rotation_generation
        {
            self.vault_rotation_in_progress
                .store(false, Ordering::SeqCst);
        }
    }
}

impl LinuxVaultRotationRunner {
    pub fn ticket(&self) -> &VaultRotationTicket {
        &self.ticket
    }

    pub async fn run(mut self) -> VaultRotationExecution {
        let _sync_guard = self.sync_lock.lock().await;
        let ticket = self.ticket.clone();
        let old_vmk = self.old_vmk.clone();
        let vault_rotation_in_progress = Arc::clone(&self.vault_rotation_in_progress);
        let active_rotation_generation = Arc::clone(&self.active_rotation_generation);
        let (new_vmk, result) = if let Some(engine) = self.engine.take() {
            match rotate_vault_with_remote_sync(
                &engine,
                &self.old_vmk,
                &self.new_passphrase,
                KdfParams::interactive(),
                &self.actor,
            )
            .await
            {
                Ok(report) => {
                    let recovery_words = report
                        .recovery_key_mnemonic
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    let new_vmk = report.new_vmk;
                    let outcome = VaultRotationOutcome {
                        vault_kdf_salt: report.vault_kdf_salt,
                        vault_key_check: report.vault_key_check,
                        wrapped_vmk_by_recovery: report.wrapped_vmk_by_recovery,
                        recovery_words,
                        recovery_base32_grouped: report.recovery_key_base32,
                        rekeyed_items: report.rekeyed_items as u64,
                        rekeyed_revisions_count: report.rekeyed_revisions_count as u64,
                        synced_remote: report.synced_remote,
                        pushed_acked: report.pushed_acked as u64,
                        pending_outbox: 0,
                        incomplete_remote_rotation: false,
                        push_error: None,
                    };
                    (Some(new_vmk), Ok(outcome))
                }
                Err(SyncError::IncompleteVaultRotation(info)) => {
                    let push_error = Some(info.to_string());
                    let recovery_words = info
                        .recovery_key_mnemonic
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    let new_vmk = info.new_vmk;
                    let outcome = VaultRotationOutcome {
                        vault_kdf_salt: info.vault_kdf_salt,
                        vault_key_check: info.vault_key_check,
                        wrapped_vmk_by_recovery: info.wrapped_vmk_by_recovery,
                        recovery_words,
                        recovery_base32_grouped: info.recovery_key_base32,
                        rekeyed_items: info.rekeyed_items as u64,
                        rekeyed_revisions_count: info.rekeyed_revisions_count as u64,
                        synced_remote: false,
                        pushed_acked: info.applied_count as u64,
                        pending_outbox: info.pending_outbox as u64,
                        incomplete_remote_rotation: true,
                        push_error,
                    };
                    (Some(new_vmk), Ok(outcome))
                }
                Err(err) => (None, Err(err.into())),
            }
        } else {
            match rotate_vault_local(
                &self.storage,
                &self.old_vmk,
                &self.new_passphrase,
                KdfParams::interactive(),
                &self.actor,
            ) {
                Ok(report) => {
                    let recovery_words = report
                        .recovery_key_mnemonic
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    let pending_outbox = self.storage.count_outbox_pending().unwrap_or(0) as u64;
                    let new_vmk = report.new_vmk;
                    let outcome = VaultRotationOutcome {
                        vault_kdf_salt: report.vault_kdf_salt,
                        vault_key_check: report.vault_key_check,
                        wrapped_vmk_by_recovery: report.wrapped_vmk_by_recovery,
                        recovery_words,
                        recovery_base32_grouped: report.recovery_key_base32,
                        rekeyed_items: report.rekeyed_items as u64,
                        rekeyed_revisions_count: report.rekeyed_revisions_count as u64,
                        synced_remote: false,
                        pushed_acked: 0,
                        pending_outbox,
                        incomplete_remote_rotation: false,
                        push_error: None,
                    };
                    (Some(new_vmk), Ok(outcome))
                }
                Err(err) => (None, Err(err.into())),
            }
        };
        self.armed = false;
        VaultRotationExecution {
            ticket,
            old_vmk,
            new_vmk,
            result,
            vault_rotation_in_progress,
            active_rotation_generation,
            armed: true,
        }
    }
}

#[derive(Clone)]
pub struct LinuxBlobService {
    storage: Arc<Storage>,
    blob_cache: Arc<Mutex<BlobCache>>,
    client: SyncHttpClient,
    vault_vmk: Option<VaultMasterKey>,
}

impl LinuxBlobService {
    fn ensure_valid_sha256(sha256: &str) -> Result<(), LinuxCoreError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(LinuxCoreError::InvalidInput(format!(
                "invalid sha256: {sha256}"
            )));
        }
        Ok(())
    }

    fn build_engine(&self) -> Result<SyncEngine, LinuxCoreError> {
        let (blobs_dir, blob_max_bytes) = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            (guard.root_dir().to_path_buf(), guard.max_bytes())
        };
        let engine = SyncEngine::new(
            self.client.clone(),
            self.storage.clone(),
            SyncEngineConfig {
                blobs_dir: Some(blobs_dir),
                blob_max_bytes,
                ..SyncEngineConfig::default()
            },
        )?;
        engine.set_vault_master_key(self.vault_vmk.clone());
        Ok(engine)
    }

    pub async fn upload_blob(&self, sha256: &str) -> Result<(), LinuxCoreError> {
        Self::ensure_valid_sha256(sha256)?;
        let engine = self.build_engine()?;
        let bytes = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            guard.get(&self.storage, sha256, now_ms())?
        }
        .ok_or_else(|| {
            LinuxCoreError::NotFound(format!("blob not found in local cache: {sha256}"))
        })?;
        let meta = self.storage.get_blob_meta(sha256)?;
        let mime_type = meta
            .as_ref()
            .map_or("application/octet-stream", |m| m.mime_type.as_str());
        let is_encrypted = meta.as_ref().is_some_and(|m| m.is_encrypted);
        let thumb_r2_key = meta.as_ref().and_then(|m| m.thumb_r2_key.as_deref());
        let _ = engine
            .upload_blob(&bytes, mime_type, is_encrypted, thumb_r2_key)
            .await?;
        Ok(())
    }

    pub async fn fetch_blob(&self, sha256: &str, pinned: bool) -> Result<Vec<u8>, LinuxCoreError> {
        Self::ensure_valid_sha256(sha256)?;
        let ts = now_ms();
        {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            if let Some(cached) = guard.get(&self.storage, sha256, ts)? {
                if pinned {
                    let _ = guard.pin(&self.storage, sha256, true)?;
                }
                if self.storage.get_blob_meta(sha256)?.is_none() {
                    self.storage.upsert_blob_meta(&BlobMeta {
                        sha256: sha256.to_string(),
                        r2_key: BlobMeta::r2_key_for_sha256(sha256)?,
                        mime_type: "application/octet-stream".to_string(),
                        byte_size: cached.len() as u64,
                        is_encrypted: false,
                        thumb_r2_key: None,
                        created_at: ts,
                    })?;
                }
                return Ok(cached);
            }
        }

        let downloaded = self.client.download_blob(sha256).await?;
        {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            if (downloaded.bytes.len() as u64) <= guard.max_bytes() {
                let _ = guard.put(&self.storage, Some(sha256), &downloaded.bytes, pinned, ts)?;
            }
        }
        let existing_meta = self.storage.get_blob_meta(sha256)?;
        self.storage.upsert_blob_meta(&BlobMeta {
            sha256: sha256.to_string(),
            r2_key: existing_meta
                .as_ref()
                .map(|m| m.r2_key.clone())
                .unwrap_or(BlobMeta::r2_key_for_sha256(sha256)?),
            mime_type: downloaded.content_type,
            byte_size: downloaded.bytes.len() as u64,
            is_encrypted: existing_meta.as_ref().is_some_and(|m| m.is_encrypted),
            thumb_r2_key: existing_meta.and_then(|m| m.thumb_r2_key),
            created_at: ts,
        })?;
        Ok(downloaded.bytes)
    }

    pub async fn upload_blob_thumbnail(
        &self,
        sha256: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<(), LinuxCoreError> {
        Self::ensure_valid_sha256(sha256)?;
        if bytes.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "thumbnail payload must not be empty".to_string(),
            ));
        }
        if self.storage.is_blob_encrypted(sha256)? {
            return Err(LinuxCoreError::InvalidInput(
                "cannot upload unencrypted thumbnail for encrypted (e2ee_v1) blob".to_string(),
            ));
        }
        let uploaded = self
            .client
            .upload_blob_thumbnail(sha256, bytes, mime_type)
            .await?;
        if let Some(mut meta) = self.storage.get_blob_meta(sha256)? {
            meta.thumb_r2_key = Some(uploaded.thumb_r2_key);
            self.storage.upsert_blob_meta(&meta)?;
        }
        Ok(())
    }

    pub async fn fetch_blob_thumbnail(
        &self,
        sha256: &str,
    ) -> Result<Option<Vec<u8>>, LinuxCoreError> {
        Self::ensure_valid_sha256(sha256)?;
        let downloaded = self.client.fetch_blob_thumbnail(sha256).await?;
        Ok(downloaded.map(|d| d.bytes))
    }
}

pub struct LinuxWatchRunner {
    engine: Arc<SyncEngine>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    storage: Arc<Storage>,
    vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
    vault_index: Arc<Mutex<Option<VaultSearchIndex>>>,
    vault_index_generation: Arc<AtomicU64>,
}

impl LinuxWatchRunner {
    pub async fn run(
        self,
        max_events: Option<u64>,
        timeout_secs: Option<u64>,
        pull_only: bool,
    ) -> Result<WatchRunOutcome, LinuxCoreError> {
        let _sync_guard = self.sync_lock.lock().await;
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        self.engine.set_vault_master_key(vmk);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let timeout = match (max_events, timeout_secs) {
            (_, Some(secs)) => Some(Duration::from_secs(secs)),
            (None, None) => Some(Duration::from_secs(30)),
            (Some(_), None) => None,
        };
        let options = WatchOptions {
            pull_only,
            max_events: max_events.map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
            timeout,
        };
        let mut pushes_run: u64 = 0;
        let mut last_refreshed_seq = self.storage.last_synced_seq()?;
        let mut needs_refresh = false;
        let mut refresh_err: Option<LinuxCoreError> = None;

        let rep = {
            let mut try_refresh = || {
                needs_refresh = true;
                if refresh_err.is_none() {
                    match install_vault_index_parts(
                        &self.storage,
                        &self.vault_vmk,
                        &self.vault_index,
                        &self.vault_index_generation,
                        None,
                    ) {
                        Ok(()) => {
                            needs_refresh = false;
                            if let Ok(seq) = self.storage.last_synced_seq() {
                                last_refreshed_seq = last_refreshed_seq.max(seq);
                            }
                        }
                        Err(err) => refresh_err = Some(err),
                    }
                }
            };
            match self
                .engine
                .watch_with_callback(options, shutdown_rx, |note| match note {
                    SyncNotification::DeltaSynced(delta) => {
                        if LinuxWorkspaceState::pull_mutated_items_or_tags(delta) {
                            try_refresh();
                        }
                    }
                    SyncNotification::OutboxPushed(push) => {
                        pushes_run = pushes_run.saturating_add(1);
                        if push.applied_count > 0 || push.conflict_count > 0 {
                            try_refresh();
                        }
                    }
                    SyncNotification::Error { .. } => {
                        try_refresh();
                    }
                    _ => {}
                })
                .await
            {
                Ok(rep) => rep,
                Err(err) => {
                    let _ = install_vault_index_parts(
                        &self.storage,
                        &self.vault_vmk,
                        &self.vault_index,
                        &self.vault_index_generation,
                        None,
                    );
                    return Err(err.into());
                }
            }
        };

        if let Some(err) = refresh_err {
            return Err(err);
        }
        if needs_refresh || self.storage.last_synced_seq()? != last_refreshed_seq {
            install_vault_index_parts(
                &self.storage,
                &self.vault_vmk,
                &self.vault_index,
                &self.vault_index_generation,
                None,
            )?;
        }

        let stop_reason = match rep.stop_reason {
            WatchStopReason::MaxEvents => "max_events".to_string(),
            WatchStopReason::Timeout => "timeout".to_string(),
            WatchStopReason::Shutdown => "shutdown".to_string(),
            WatchStopReason::Completed => "completed".to_string(),
        };

        Ok(WatchRunOutcome {
            report: WatchReport {
                events_received: rep.events_received as u64,
                pulls_run: rep.deltas_pulled as u64,
                pushes_run,
                reconnects: u64::from(rep.reconnect_count),
                last_synced_seq: self.storage.last_synced_seq()?,
                stop_reason,
            },
        })
    }
}

pub struct LinuxSyncRunner {
    engine: SyncEngine,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    storage: Arc<Storage>,
    vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
    vault_index: Arc<Mutex<Option<VaultSearchIndex>>>,
    vault_index_generation: Arc<AtomicU64>,
}

impl LinuxSyncRunner {
    pub async fn run(self) -> Result<SyncRunOutcome, LinuxCoreError> {
        let _sync_guard = self.sync_lock.lock().await;
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        self.engine.set_vault_master_key(vmk);
        let rep = match self.engine.sync_now().await {
            Ok(rep) => {
                let mutated = LinuxWorkspaceState::pull_mutated_items_or_tags(&rep.initial_pull)
                    || rep.push.applied_count > 0
                    || rep.push.conflict_count > 0
                    || rep
                        .follow_up_pull
                        .as_ref()
                        .is_some_and(LinuxWorkspaceState::pull_mutated_items_or_tags);
                if mutated {
                    install_vault_index_parts(
                        &self.storage,
                        &self.vault_vmk,
                        &self.vault_index,
                        &self.vault_index_generation,
                        None,
                    )?;
                }
                rep
            }
            Err(err) => {
                let _ = install_vault_index_parts(
                    &self.storage,
                    &self.vault_vmk,
                    &self.vault_index,
                    &self.vault_index_generation,
                    None,
                );
                return Err(err.into());
            }
        };
        let pulled = rep.initial_pull.entries_applied
            + rep.follow_up_pull.as_ref().map_or(0, |p| p.entries_applied);
        Ok(SyncRunOutcome {
            pulled_changes: pulled as u64,
            pushed_acked: rep.push.applied_count as u64,
            pushed_rejected: rep
                .push
                .mutations_processed
                .saturating_sub(rep.push.applied_count) as u64,
        })
    }
}

pub(crate) fn delta_pull_mutated_items_or_tags(rep: &DeltaPullReport) -> bool {
    rep.items_upserted > 0 || rep.items_deleted > 0 || rep.tags_upserted > 0 || rep.tags_deleted > 0
}

pub(crate) fn install_vault_index_parts(
    storage: &Arc<Storage>,
    vault_vmk: &Arc<Mutex<Option<VaultMasterKey>>>,
    vault_index: &Arc<Mutex<Option<VaultSearchIndex>>>,
    vault_index_generation: &Arc<AtomicU64>,
    target_vmk: Option<VaultMasterKey>,
) -> Result<(), LinuxCoreError> {
    const MAX_REFRESH_RETRIES: usize = 4;
    for _ in 0..MAX_REFRESH_RETRIES {
        let (vmk, start_gen) = {
            let vmk_guard = vault_vmk.lock().expect("vmk lock");
            let vmk = match target_vmk.as_ref() {
                Some(vmk) => vmk.clone(),
                None => match vmk_guard.as_ref() {
                    Some(vmk) => vmk.clone(),
                    None => return Ok(()),
                },
            };
            let _idx_guard = vault_index.lock().expect("vault idx lock");
            (vmk, vault_index_generation.load(Ordering::SeqCst))
        };
        if target_vmk.is_some() {
            let _ = storage.rekey_all_verified_conflict_copies(&vmk)?;
        }
        let refreshed = VaultSearchIndex::unlock_from_storage(storage, &vmk)?;
        let mut vmk_guard = vault_vmk.lock().expect("vmk lock");
        if target_vmk.is_none() && vmk_guard.is_none() {
            return Ok(());
        }
        let mut idx_guard = vault_index.lock().expect("vault idx lock");
        if vault_index_generation.load(Ordering::SeqCst) == start_gen {
            if let Some(vmk) = target_vmk {
                *vmk_guard = Some(vmk);
            }
            *idx_guard = Some(refreshed);
            vault_index_generation.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum SaveDraftOutcome {
    NoChanges,
    Saved(ItemViewDetail),
    ConflictDetected { conflict: DraftConflict },
}

struct DecryptedFields {
    title: Option<String>,
    content: Option<Option<String>>,
    locked: bool,
}

struct SealedPendingDraft {
    item_id: String,
    base_revision: Option<u64>,
    encrypted: EncryptedItemData,
}

struct ProtectedVaultRotationOutcome {
    outcome: VaultRotationOutcome,
}

impl ProtectedVaultRotationOutcome {
    fn from_outcome(outcome: &VaultRotationOutcome) -> Self {
        Self {
            outcome: outcome.clone(),
        }
    }

    fn outcome(&self) -> &VaultRotationOutcome {
        &self.outcome
    }
}

impl fmt::Debug for ProtectedVaultRotationOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtectedVaultRotationOutcome")
            .field("rekeyed_items", &self.outcome.rekeyed_items)
            .field(
                "rekeyed_revisions_count",
                &self.outcome.rekeyed_revisions_count,
            )
            .field("synced_remote", &self.outcome.synced_remote)
            .field("pending_outbox", &self.outcome.pending_outbox)
            .field(
                "incomplete_remote_rotation",
                &self.outcome.incomplete_remote_rotation,
            )
            .field("recovery_words", &"[REDACTED]")
            .field("recovery_base32_grouped", &"[REDACTED]")
            .finish()
    }
}

impl Drop for ProtectedVaultRotationOutcome {
    fn drop(&mut self) {
        self.outcome.vault_kdf_salt.zeroize();
        self.outcome.vault_key_check.zeroize();
        self.outcome.wrapped_vmk_by_recovery.zeroize();
        for word in &mut self.outcome.recovery_words {
            word.zeroize();
        }
        self.outcome.recovery_words.clear();
        self.outcome.recovery_base32_grouped.zeroize();
        if let Some(err) = &mut self.outcome.push_error {
            err.zeroize();
        }
    }
}

pub struct LinuxWorkspaceState {
    storage: Arc<Storage>,
    blob_cache: Arc<Mutex<BlobCache>>,
    vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
    vault_index: Arc<Mutex<Option<VaultSearchIndex>>>,
    vault_index_generation: Arc<AtomicU64>,
    vault_rotation_in_progress: Arc<AtomicBool>,
    vault_rotation_generation: Arc<AtomicU64>,
    vault_lock_generation: AtomicU64,
    app_lock_generation: AtomicU64,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    sync_config: Mutex<Option<SyncConfiguration>>,
    sync_config_generation: AtomicU64,
    keyring: Arc<dyn SecretKeyring>,
    runtime: tokio::runtime::Runtime,
    folders: Vec<Folder>,
    tags: Vec<Tag>,
    items: Vec<ItemView>,
    filter: FilterCriteria,
    active_theme: ResolvedTheme,
    keymap_mode: KeymapMode,
    keymap_overrides_json: Option<String>,
    active_keymap_overrides_locally_approved: bool,
    pending_remote_keymap_overrides: Option<PendingRemoteKeymapOverrides>,
    layout: AdaptiveLayoutState,
    share_state: PublicShareState,
    token_state: TokenManagementState,
    passkey_state: PasskeyManagementState,
    password_state: PasswordRotationState,
    search_state: SearchState,
    graph_state: GraphState,
    ai_state: AiIndexState,
    config_state: WorkspaceConfigState,
    sealed_pending_draft: Option<SealedPendingDraft>,
    pending_vault_rotation_outcome: Option<ProtectedVaultRotationOutcome>,
    selected_revisions: Vec<ItemRevision>,
    selected_revisions_vault_locked: bool,
    vault_configured: bool,
    vault_unlocked: bool,
    pin_configured: bool,
    app_locked: bool,
    pin_rate_limit: PinRateLimitState,
    auth_endpoint_url: Option<String>,
    signed_in_username: Option<String>,
    is_signed_in: bool,
    outbox_pending: u64,
    last_synced_seq: u64,
    cold_start_latency_ms: Option<f64>,
}

impl LinuxWorkspaceState {
    pub fn open(
        db_path: impl AsRef<Path>,
        blobs_dir: impl AsRef<Path>,
        blob_max_bytes: u64,
        keyring: Arc<dyn SecretKeyring>,
    ) -> Result<Self, LinuxCoreError> {
        let db = db_path.as_ref();
        if let Some(parent) = db.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let storage = Storage::open(db)?;
        Self::from_storage(
            storage,
            blobs_dir.as_ref().to_path_buf(),
            blob_max_bytes,
            keyring,
        )
    }

    pub fn open_in_memory(
        blobs_dir: impl AsRef<Path>,
        keyring: Arc<dyn SecretKeyring>,
    ) -> Result<Self, LinuxCoreError> {
        let storage = Storage::open_in_memory()?;
        Self::from_storage(
            storage,
            blobs_dir.as_ref().to_path_buf(),
            128 * 1024 * 1024,
            keyring,
        )
    }

    fn from_storage(
        storage: Storage,
        blobs_dir: PathBuf,
        max_bytes: u64,
        keyring: Arc<dyn SecretKeyring>,
    ) -> Result<Self, LinuxCoreError> {
        fs::create_dir_all(&blobs_dir)?;
        let blob_cache = BlobCache::new(blobs_dir, max_bytes)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let active_theme = builtin_presets().into_iter().next().ok_or_else(|| {
            LinuxCoreError::NotFound("no built-in theme presets available".to_string())
        })?;
        Ok(Self {
            storage: Arc::new(storage),
            blob_cache: Arc::new(Mutex::new(blob_cache)),
            vault_vmk: Arc::new(Mutex::new(None)),
            vault_index: Arc::new(Mutex::new(None)),
            vault_index_generation: Arc::new(AtomicU64::new(0)),
            vault_rotation_in_progress: Arc::new(AtomicBool::new(false)),
            vault_rotation_generation: Arc::new(AtomicU64::new(0)),
            vault_lock_generation: AtomicU64::new(0),
            app_lock_generation: AtomicU64::new(0),
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            sync_config: Mutex::new(None),
            sync_config_generation: AtomicU64::new(0),
            keyring,
            runtime,
            folders: Vec::new(),
            tags: Vec::new(),
            items: Vec::new(),
            filter: FilterCriteria::default(),
            active_theme,
            keymap_mode: KeymapMode::Default,
            keymap_overrides_json: None,
            active_keymap_overrides_locally_approved: false,
            pending_remote_keymap_overrides: None,
            layout: AdaptiveLayoutState::default(),
            share_state: PublicShareState::default(),
            token_state: TokenManagementState::default(),
            passkey_state: PasskeyManagementState::default(),
            password_state: PasswordRotationState::default(),
            search_state: SearchState::default(),
            graph_state: GraphState::default(),
            ai_state: AiIndexState::default(),
            config_state: WorkspaceConfigState::default(),
            sealed_pending_draft: None,
            pending_vault_rotation_outcome: None,
            selected_revisions: Vec::new(),
            selected_revisions_vault_locked: false,
            vault_configured: false,
            vault_unlocked: false,
            pin_configured: false,
            app_locked: false,
            pin_rate_limit: PinRateLimitState::default(),
            auth_endpoint_url: None,
            signed_in_username: None,
            is_signed_in: false,
            outbox_pending: 0,
            last_synced_seq: 0,
            cold_start_latency_ms: None,
        })
    }

    pub fn folders(&self) -> &[Folder] {
        &self.folders
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    pub fn items(&self) -> &[ItemView] {
        &self.items
    }

    pub fn filter(&self) -> &FilterCriteria {
        &self.filter
    }

    pub fn active_theme(&self) -> &ResolvedTheme {
        &self.active_theme
    }

    pub fn active_theme_css(&self) -> String {
        generate_gtk_css(&self.active_theme)
    }

    pub fn keymap_mode(&self) -> KeymapMode {
        self.keymap_mode
    }

    pub fn keymap_overrides_json(&self) -> Option<&str> {
        self.keymap_overrides_json.as_deref()
    }

    pub fn is_active_keymap_overrides_locally_approved(&self) -> bool {
        !self.app_locked && self.active_keymap_overrides_locally_approved
    }

    pub fn pending_remote_keymap_overrides(&self) -> Option<&PendingRemoteKeymapOverrides> {
        if self.app_locked {
            None
        } else {
            self.pending_remote_keymap_overrides.as_ref()
        }
    }

    pub fn approve_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let Some(pending) = self.pending_remote_keymap_overrides.clone() else {
            return Ok(None);
        };
        validate_remote_keymap_overrides_json(&pending.value_json, true)?;
        let mut state = self.load_persisted_keymap_approval_state();
        state.approved = Some(KeymapApprovalRecord {
            revision: pending.revision,
            payload_digest: pending.payload_digest.clone(),
        });
        state.rejected = None;
        state.approved_overrides_json = Some(pending.value_json.clone());
        state.active_overrides_locally_approved = true;
        state.pending_local_save_payload_digest = None;
        self.save_persisted_keymap_approval_state(&state)?;

        self.pending_remote_keymap_overrides = None;
        self.keymap_overrides_json = Some(pending.value_json.clone());
        self.active_keymap_overrides_locally_approved = true;
        self.config_state.config_error = None;
        self.config_state.config_conflict = None;
        self.config_state.config_message = Some(format!(
            "Approved remote keymap.overrides (rev {}).",
            pending.revision
        ));
        Ok(Some(pending))
    }

    pub fn reject_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let Some(pending) = self.pending_remote_keymap_overrides.take() else {
            return Ok(None);
        };
        let mut state = self.load_persisted_keymap_approval_state();
        state.rejected = Some(KeymapApprovalRecord {
            revision: pending.revision,
            payload_digest: pending.payload_digest.clone(),
        });
        self.save_persisted_keymap_approval_state(&state)?;

        self.keymap_overrides_json = state.approved_overrides_json;
        self.active_keymap_overrides_locally_approved = state.active_overrides_locally_approved;
        self.config_state.config_error = None;
        self.config_state.config_conflict = None;
        self.config_state.config_message = Some(format!(
            "Rejected remote keymap.overrides (rev {}); keeping previous overrides.",
            pending.revision
        ));
        Ok(Some(pending))
    }

    pub fn layout(&self) -> &AdaptiveLayoutState {
        &self.layout
    }

    pub fn layout_mut(&mut self) -> &mut AdaptiveLayoutState {
        &mut self.layout
    }

    pub fn share_state(&self) -> &PublicShareState {
        &self.share_state
    }

    pub fn share_state_mut(&mut self) -> &mut PublicShareState {
        &mut self.share_state
    }

    pub fn token_state(&self) -> &TokenManagementState {
        &self.token_state
    }

    pub fn token_state_mut(&mut self) -> &mut TokenManagementState {
        &mut self.token_state
    }

    pub fn passkey_state(&self) -> &PasskeyManagementState {
        &self.passkey_state
    }

    pub fn passkey_state_mut(&mut self) -> &mut PasskeyManagementState {
        &mut self.passkey_state
    }

    pub fn password_state(&self) -> &PasswordRotationState {
        &self.password_state
    }

    pub fn password_state_mut(&mut self) -> &mut PasswordRotationState {
        &mut self.password_state
    }

    pub fn search_state(&self) -> &SearchState {
        &self.search_state
    }

    pub fn search_state_mut(&mut self) -> &mut SearchState {
        &mut self.search_state
    }

    pub fn graph_state(&self) -> &GraphState {
        &self.graph_state
    }

    pub fn graph_state_mut(&mut self) -> &mut GraphState {
        &mut self.graph_state
    }

    pub fn ai_state(&self) -> &AiIndexState {
        &self.ai_state
    }

    pub fn ai_state_mut(&mut self) -> &mut AiIndexState {
        &mut self.ai_state
    }

    pub fn has_pending_vault_rotation_outcome(&self) -> bool {
        !self.app_locked && self.pending_vault_rotation_outcome.is_some()
    }

    pub fn pending_vault_rotation_outcome(&self) -> Option<&VaultRotationOutcome> {
        if self.app_locked {
            None
        } else {
            self.pending_vault_rotation_outcome
                .as_ref()
                .map(ProtectedVaultRotationOutcome::outcome)
        }
    }

    pub fn take_pending_vault_rotation_outcome(&mut self) -> Option<VaultRotationOutcome> {
        if self.app_locked {
            None
        } else {
            self.pending_vault_rotation_outcome
                .take()
                .map(|p| p.outcome().clone())
        }
    }

    pub fn clear_pending_vault_rotation_outcome(&mut self) {
        self.pending_vault_rotation_outcome = None;
    }

    pub fn config_state(&self) -> &WorkspaceConfigState {
        &self.config_state
    }

    pub fn config_state_mut(&mut self) -> &mut WorkspaceConfigState {
        &mut self.config_state
    }

    pub fn selected_revisions(&self) -> &[ItemRevision] {
        &self.selected_revisions
    }

    pub fn is_selected_revisions_vault_locked(&self) -> bool {
        self.selected_revisions_vault_locked
    }

    pub fn vault_configured(&self) -> bool {
        self.vault_configured
    }

    pub fn is_vault_unlocked(&self) -> bool {
        self.vault_vmk.lock().expect("vmk lock").is_some()
    }

    pub fn is_vault_rotation_in_progress(&self) -> bool {
        self.vault_rotation_in_progress.load(Ordering::SeqCst)
    }

    fn ensure_not_vault_rotating(&self) -> Result<(), LinuxCoreError> {
        if self.is_vault_rotation_in_progress() {
            return Err(LinuxCoreError::Conflict(
                "privacy vault passphrase rotation is in progress".to_string(),
            ));
        }
        Ok(())
    }

    pub fn pin_configured(&self) -> bool {
        self.pin_configured
    }

    pub fn is_app_locked(&self) -> bool {
        self.app_locked
    }

    pub fn pin_failed_attempts(&self) -> u32 {
        self.pin_rate_limit.failed_attempts
    }

    pub fn pin_lockout_remaining_seconds(&self) -> u64 {
        self.pin_rate_limit.remaining_lockout_seconds(now_ms())
    }

    pub fn auth_endpoint_url(&self) -> Option<&str> {
        self.auth_endpoint_url.as_deref()
    }

    pub fn signed_in_username(&self) -> Option<&str> {
        self.signed_in_username.as_deref()
    }

    pub fn is_signed_in(&self) -> bool {
        self.is_signed_in
    }

    pub fn is_sync_configured(&self) -> bool {
        self.sync_config.lock().expect("sync config lock").is_some()
    }

    pub fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }

    pub fn outbox_pending(&self) -> u64 {
        self.outbox_pending
    }

    pub fn last_synced_seq(&self) -> u64 {
        self.last_synced_seq
    }

    pub fn cold_start_latency_ms(&self) -> Option<f64> {
        self.cold_start_latency_ms
    }

    pub fn bootstrap_cold_start(
        &mut self,
        recent_limit: usize,
    ) -> Result<ColdStartSnapshot, LinuxCoreError> {
        let start = Instant::now();
        let last_open_item_id = self.storage.get_sync_state(SYNC_STATE_LAST_OPEN_ITEM)?;
        let last_open_item = match last_open_item_id.as_deref() {
            Some(id) => self
                .storage
                .get_item_detail(id)?
                .map(|d| self.to_item_view_detail_snapshot(d))
                .transpose()?,
            None => None,
        };
        let raw_items = self.storage.list_items(&ItemFilter {
            include_deleted: false,
            limit: recent_limit.max(1),
            offset: 0,
            ..Default::default()
        })?;
        let mut recent_items = Vec::with_capacity(raw_items.len());
        for item in raw_items {
            recent_items.push(self.to_item_view(item)?);
        }
        let folders = self.storage.list_folders(None, false)?;
        let tags = self.storage.list_tags(None, false)?;
        let active_theme = self.resolve_active_theme()?;
        let keymap_mode = self.resolve_keymap_mode()?;
        let vault_configured = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .is_some()
            && self
                .storage
                .get_sync_state(SYNC_STATE_VAULT_CHECK)?
                .is_some();
        let vault_unlocked = self.is_vault_unlocked();
        let pin_configured = self
            .storage
            .get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?
            .is_some();
        let pin_rate_limit = self.load_pin_rate_limit_state()?;
        let auth_endpoint_url = self.storage.get_sync_state(SYNC_STATE_AUTH_ENDPOINT)?;
        let signed_in_username = self.storage.get_sync_state(SYNC_STATE_AUTH_USERNAME)?;
        let outbox_pending = self.storage.count_outbox_pending()? as u64;
        let last_synced_seq = self.storage.last_synced_seq()?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

        self.folders = folders.clone();
        self.tags = tags.clone();
        self.items = recent_items.clone();
        self.active_theme = active_theme.clone();
        self.keymap_mode = keymap_mode;
        self.keymap_overrides_json = None;
        self.active_keymap_overrides_locally_approved = false;
        self.pending_remote_keymap_overrides = None;
        self.vault_configured = vault_configured;
        self.vault_unlocked = vault_unlocked;
        self.pin_configured = pin_configured;
        self.pin_rate_limit = pin_rate_limit;
        if pin_configured {
            self.app_locked = true;
        }
        self.auth_endpoint_url = auth_endpoint_url;
        self.signed_in_username = signed_in_username;
        self.load_persisted_session_if_unlocked();
        self.outbox_pending = outbox_pending;
        self.last_synced_seq = last_synced_seq;
        self.cold_start_latency_ms = Some(elapsed_ms);
        self.layout.draft.reconcile(last_open_item.as_ref());
        self.layout.sync_active_split_item();
        if let Some(ref detail) = last_open_item
            && detail.item.deleted_at.is_none()
        {
            self.layout.ensure_tab_open(&detail.item.id);
        }
        self.sync_find_replace_with_active_item(false);
        let ai_global_policy = if self.app_locked {
            self.ai_state.reset_for_lock_or_logout();
            self.config_state.reset_for_lock_or_logout();
            self.clear_selected_revisions();
            AiGlobalPolicy::from_config_entry(None)
        } else {
            self.config_state.sync_endpoint(
                self.current_sync_endpoint(),
                self.current_sync_config_generation(),
            );
            self.reload_cached_config_state()?;
            let is_vault = last_open_item_id
                .as_deref()
                .and_then(|id| self.is_item_id_vault_isolated(id).ok())
                .unwrap_or(false);
            self.ai_state
                .prepare_active_item_context(last_open_item_id.as_deref(), is_vault);
            self.refresh_selected_revisions()?;
            self.config_state.ai_global_policy.clone()
        };

        Ok(ColdStartSnapshot {
            last_open_item_id,
            last_open_item,
            recent_items,
            folders,
            tags,
            active_theme,
            keymap_mode: self.keymap_mode,
            keymap_overrides_json: self.keymap_overrides_json.clone(),
            keymap_overrides_locally_approved: self.is_active_keymap_overrides_locally_approved(),
            pending_remote_keymap_overrides: self.pending_remote_keymap_overrides().cloned(),
            ai_global_policy,
            vault_configured,
            vault_unlocked,
            pin_configured,
            outbox_pending,
            last_synced_seq,
            cold_start_latency_ms: elapsed_ms,
        })
    }

    pub fn set_last_open_item_id(&self, item_id: Option<String>) -> Result<(), LinuxCoreError> {
        match item_id {
            Some(id) => self
                .storage
                .set_sync_state(SYNC_STATE_LAST_OPEN_ITEM, &id, now_ms())?,
            None => {
                let _ = self.storage.delete_sync_state(SYNC_STATE_LAST_OPEN_ITEM)?;
            }
        }
        Ok(())
    }

    fn invalidate_search_if_scope_changed(
        &mut self,
        prev_kind: Option<ItemKind>,
        prev_folder_id: Option<&str>,
    ) {
        if self.filter.kind != prev_kind
            || normalize_folder_id(self.filter.folder_id.as_deref())
                != normalize_folder_id(prev_folder_id)
        {
            self.search_state.invalidate_scope();
        }
    }

    pub fn select_folder(&mut self, folder_id: Option<String>) -> Result<(), LinuxCoreError> {
        let prev_kind = self.filter.kind;
        let prev_folder_id = self.filter.folder_id.clone();
        self.filter.folder_id = folder_id.clone();
        self.filter.tag_name = None;
        self.filter.pinned_only = false;
        self.filter.include_deleted = false;
        self.filter.trash_only = false;
        self.layout.selected_folder_id = folder_id;
        self.invalidate_search_if_scope_changed(prev_kind, prev_folder_id.as_deref());
        self.reload_filtered_items()
    }

    pub fn select_tag(&mut self, tag_name: Option<String>) -> Result<(), LinuxCoreError> {
        let prev_kind = self.filter.kind;
        let prev_folder_id = self.filter.folder_id.clone();
        self.filter.tag_name = tag_name;
        self.filter.folder_id = None;
        self.filter.pinned_only = false;
        self.filter.include_deleted = false;
        self.filter.trash_only = false;
        self.layout.selected_folder_id = None;
        self.invalidate_search_if_scope_changed(prev_kind, prev_folder_id.as_deref());
        self.reload_filtered_items()
    }

    pub fn set_pinned_only(&mut self, pinned_only: bool) -> Result<(), LinuxCoreError> {
        let prev_kind = self.filter.kind;
        let prev_folder_id = self.filter.folder_id.clone();
        self.filter.pinned_only = pinned_only;
        if pinned_only {
            self.filter.folder_id = None;
            self.filter.tag_name = None;
            self.filter.include_deleted = false;
            self.filter.trash_only = false;
            self.layout.selected_folder_id = None;
        }
        self.invalidate_search_if_scope_changed(prev_kind, prev_folder_id.as_deref());
        self.reload_filtered_items()
    }

    pub fn select_trash(&mut self) -> Result<(), LinuxCoreError> {
        let prev_kind = self.filter.kind;
        let prev_folder_id = self.filter.folder_id.clone();
        self.filter.folder_id = None;
        self.filter.tag_name = None;
        self.filter.pinned_only = false;
        self.filter.include_deleted = true;
        self.filter.trash_only = true;
        self.layout.selected_folder_id = None;
        self.invalidate_search_if_scope_changed(prev_kind, prev_folder_id.as_deref());
        self.reload_filtered_items()
    }

    pub fn set_include_deleted(&mut self, include_deleted: bool) -> Result<(), LinuxCoreError> {
        self.filter.include_deleted = include_deleted;
        if !include_deleted {
            self.filter.trash_only = false;
        }
        self.reload_filtered_items()
    }

    pub fn set_kind_filter(&mut self, kind: Option<ItemKind>) -> Result<(), LinuxCoreError> {
        let prev_kind = self.filter.kind;
        let prev_folder_id = self.filter.folder_id.clone();
        self.filter.kind = kind;
        self.invalidate_search_if_scope_changed(prev_kind, prev_folder_id.as_deref());
        self.reload_filtered_items()
    }

    pub fn reload_filtered_items(&mut self) -> Result<(), LinuxCoreError> {
        let raw = if self.filter.trash_only {
            self.list_all_items(ItemFilter {
                kind: self.filter.kind,
                include_deleted: true,
                ..Default::default()
            })?
            .into_iter()
            .filter(|item| item.deleted_at.is_some())
            .collect()
        } else {
            self.storage.list_items(&ItemFilter {
                folder_id: self.filter.folder_id.clone(),
                kind: self.filter.kind,
                tag: self.filter.tag_name.clone(),
                pinned: self.filter.pinned_only.then_some(true),
                include_deleted: self.filter.include_deleted,
                limit: 200,
                offset: 0,
                ..Default::default()
            })?
        };
        let mut views = Vec::with_capacity(raw.len());
        for item in raw {
            views.push(self.to_item_view(item)?);
        }
        self.items = views;
        self.folders = self.storage.list_folders(None, false)?;
        self.tags = self.storage.list_tags(None, false)?;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        self.last_synced_seq = self.storage.last_synced_seq()?;
        Ok(())
    }

    pub fn list_items(
        &self,
        include_deleted: bool,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<ItemView>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let raw = self.storage.list_items(&ItemFilter {
            include_deleted,
            limit: limit.max(1),
            offset,
            ..Default::default()
        })?;
        let mut views = Vec::with_capacity(raw.len());
        for item in raw {
            views.push(self.to_item_view(item)?);
        }
        Ok(views)
    }

    pub fn list_trash_items(&self) -> Result<Vec<ItemView>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let raw = self.list_all_items(ItemFilter {
            include_deleted: true,
            ..Default::default()
        })?;
        let mut views = Vec::new();
        for item in raw {
            if item.deleted_at.is_some() {
                views.push(self.to_item_view(item)?);
            }
        }
        Ok(views)
    }

    pub fn list_folders(
        &self,
        parent_id: Option<&str>,
        include_deleted: bool,
    ) -> Result<Vec<Folder>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        Ok(self.storage.list_folders(parent_id, include_deleted)?)
    }

    pub fn list_tags(
        &self,
        query: Option<&str>,
        include_deleted: bool,
    ) -> Result<Vec<Tag>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        Ok(self.storage.list_tags(query, include_deleted)?)
    }

    pub fn select_item(
        &mut self,
        item_id: Option<&str>,
    ) -> Result<Option<ItemViewDetail>, LinuxCoreError> {
        self.select_item_with_actor(item_id, "owner")
    }

    pub fn select_item_with_actor(
        &mut self,
        item_id: Option<&str>,
        actor: &str,
    ) -> Result<Option<ItemViewDetail>, LinuxCoreError> {
        self.select_item_internal(item_id, actor, true)
    }

    fn select_item_internal(
        &mut self,
        item_id: Option<&str>,
        actor: &str,
        record_history: bool,
    ) -> Result<Option<ItemViewDetail>, LinuxCoreError> {
        if self.layout.draft.selected_item_id.as_deref() == item_id {
            self.graph_state.cancel_resolve();
            self.refresh_selected_revisions()?;
            self.sync_find_replace_with_active_item(false);
            let res = match item_id {
                Some(id) => {
                    let detail = self.get_item_snapshot(id)?;
                    if let Some(ref d) = detail
                        && d.item.deleted_at.is_none()
                    {
                        self.layout.ensure_tab_open(id);
                    }
                    Ok(detail)
                }
                None => Ok(None),
            };
            self.layout.sync_active_split_item();
            return res;
        }

        let prev_non_trashed = self
            .layout
            .draft
            .selected_item_id
            .as_deref()
            .filter(|prev| self.is_item_navigable(prev).unwrap_or(false))
            .map(str::to_string);

        match self.save_dirty_draft(actor)? {
            SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
            SaveDraftOutcome::ConflictDetected { conflict } => {
                return Err(LinuxCoreError::Conflict(format!(
                    "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                    conflict.item_id, conflict.base_revision, conflict.incoming_revision
                )));
            }
        }

        self.graph_state.cancel_resolve();

        let Some(id) = item_id else {
            self.layout.draft.select_none();
            self.layout.sync_active_split_item();
            self.layout.reset_cursor_tracking();
            self.layout.close_share_sheet();
            self.layout.find_replace.clear(true, false);
            self.share_state.reset_for_item_change();
            self.ai_state.prepare_active_item_context(None, false);
            self.clear_selected_revisions();
            self.set_last_open_item_id(None)?;
            return Ok(None);
        };
        let detail = self.get_item_snapshot(id)?;
        self.layout.draft.apply_detail(detail.as_ref());
        self.layout.reset_cursor_tracking();
        self.layout.close_share_sheet();
        self.share_state.prepare_active_item_context(id, false);
        let is_vault = if let Some(ref d) = detail {
            d.item.encryption_mode == EncryptionMode::E2eeV1
                || self.is_vault_folder(d.item.folder_id.as_deref())?
        } else {
            self.is_item_id_vault_isolated(id)?
        };
        if is_vault {
            self.share_state.is_vault_blocked = true;
        }
        self.ai_state
            .prepare_active_item_context(Some(id), is_vault);
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        if let Some(vmk) = vmk {
            let _ = self.restore_sealed_pending_draft(&vmk)?;
        }
        if let Some(ref d) = detail {
            self.set_last_open_item_id(Some(id.to_string()))?;
            if d.item.deleted_at.is_none() {
                if record_history {
                    self.layout
                        .record_navigation_visit(prev_non_trashed.as_deref(), id);
                } else {
                    self.layout.ensure_tab_open(id);
                }
            }
        }
        self.layout.sync_active_split_item();
        self.refresh_selected_revisions()?;
        self.sync_find_replace_with_active_item(true);
        Ok(detail)
    }

    pub fn reconcile_selected_item(&mut self, detail: &ItemViewDetail) -> DraftResolution {
        let res = self.layout.draft.reconcile(Some(detail));
        self.layout.sync_active_split_item();
        self.sync_find_replace_with_active_item(false);
        res
    }

    pub fn create_folder(
        &mut self,
        name: &str,
        parent_id: Option<String>,
        is_vault: bool,
    ) -> Result<Folder, LinuxCoreError> {
        self.create_folder_with_policy(name, parent_id, is_vault, AiIndexPolicy::Inherit)
    }

    pub fn create_folder_with_policy(
        &mut self,
        name: &str,
        parent_id: Option<String>,
        is_vault: bool,
        ai_index_policy: AiIndexPolicy,
    ) -> Result<Folder, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let ts = now_ms();
        let id = new_uuid()?;
        let created = self.storage.create_folder(
            FolderCreate {
                id: Some(id),
                parent_id: parent_id.map(Some),
                name: name.to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(is_vault),
                ai_index_policy: Some(ai_index_policy),
            },
            ts,
        )?;
        self.enqueue_entity_mutation(
            SyncEntityType::Folder,
            created.id.clone(),
            SyncOp::Upsert,
            None,
            Some(serde_json::to_value(&created)?),
            ts,
        )?;
        self.folders = self.storage.list_folders(None, false)?;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        Ok(created)
    }

    pub fn update_folder(
        &mut self,
        id: &str,
        patch: LinuxFolderPatch,
    ) -> Result<Folder, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        if patch.clear_parent && patch.parent_id.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "clear_parent and parent_id cannot both be set".to_string(),
            ));
        }
        if patch.clear_icon && patch.icon.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "clear_icon and icon cannot both be set".to_string(),
            ));
        }
        if !patch.clear_parent
            && let Some(ref pid) = patch.parent_id
        {
            self.ensure_folder_move_preserves_vault_isolation(id, pid)?;
        }
        let parent_id = if patch.clear_parent {
            Some(None)
        } else {
            patch.parent_id.map(Some)
        };
        let icon = if patch.clear_icon {
            Some(None)
        } else {
            patch.icon.map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                }
            })
        };
        let ts = now_ms();
        let updated = self.storage.patch_folder(
            id,
            FolderPatch {
                parent_id,
                name: patch.name,
                icon,
                sort_order: patch.sort_order,
                is_vault: None,
                ai_index_policy: patch.ai_index_policy,
            },
            ts,
        )?;
        self.enqueue_entity_mutation(
            SyncEntityType::Folder,
            updated.id.clone(),
            SyncOp::Upsert,
            None,
            Some(serde_json::to_value(&updated)?),
            ts,
        )?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()?;
        Ok(updated)
    }

    pub fn delete_folder(&mut self, id: &str, permanent: bool) -> Result<(), LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let existing = self.storage.get_folder(id)?;
        let ts = now_ms();
        self.storage.delete_folder(id, permanent, ts)?;
        if existing.is_some() {
            self.enqueue_entity_mutation(
                SyncEntityType::Folder,
                id.to_string(),
                SyncOp::Delete,
                Some(permanent),
                None,
                ts,
            )?;
        }
        if self.filter.folder_id.as_deref() == Some(id) {
            self.filter.folder_id = None;
            self.layout.selected_folder_id = None;
        }
        self.search_state.invalidate_results();
        self.reload_filtered_items()
    }

    pub fn create_tag(&mut self, name: &str, color: Option<&str>) -> Result<Tag, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let ts = now_ms();
        let created = self.storage.create_tag(None, name, color, ts)?;
        self.enqueue_entity_mutation(
            SyncEntityType::Tag,
            created.id.clone(),
            SyncOp::Upsert,
            None,
            Some(serde_json::to_value(&created)?),
            ts,
        )?;
        self.tags = self.storage.list_tags(None, false)?;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        Ok(created)
    }

    pub fn delete_tag(&mut self, id: &str, permanent: bool) -> Result<(), LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let existing = self.storage.get_tag(id)?;
        let ts = now_ms();
        self.storage.delete_tag(id, permanent, ts)?;
        self.enqueue_entity_mutation(
            SyncEntityType::Tag,
            id.to_string(),
            SyncOp::Delete,
            Some(permanent),
            None,
            ts,
        )?;
        if let Some(tag) = existing
            && self.filter.tag_name.as_deref() == Some(tag.name.as_str())
        {
            self.filter.tag_name = None;
        }
        self.refresh_vault_index_if_unlocked()?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()
    }

    pub fn set_item_tags(
        &mut self,
        id: &str,
        base_revision: u64,
        tag_names: Vec<String>,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let updated = self.patch_item(
            id,
            LinuxItemPatch {
                base_revision,
                tag_names: Some(tag_names),
                ..Default::default()
            },
            actor,
        )?;
        if self.layout.draft.selected_item_id.as_deref() == Some(id) {
            self.layout.draft.reconcile(Some(&updated));
        }
        Ok(updated)
    }

    pub fn restore_item_from_trash(
        &mut self,
        id: &str,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let _ = actor;
        let existing_detail = self
            .storage
            .get_item_detail(id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {id}")))?;
        let existing = &existing_detail.item;
        if existing.deleted_at.is_none() {
            return Err(LinuxCoreError::InvalidInput(format!(
                "item {id} is not in trash"
            )));
        }
        let in_vault = self.is_vault_folder(existing.folder_id.as_deref())?;
        let is_e2ee = existing.encryption_mode == EncryptionMode::E2eeV1 || in_vault;
        if is_e2ee && !self.is_vault_unlocked() {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before restoring an E2EE or vault item".to_string(),
            ));
        }

        let ts = now_ms();
        let prev_revision = existing.revision;
        let mut restored_item = existing.clone();
        restored_item.deleted_at = None;
        restored_item.revision = prev_revision + 1;
        restored_item.updated_at = ts;

        let mut decrypted_for_index: Option<(String, Option<String>)> = None;
        if restored_item.encryption_mode == EncryptionMode::E2eeV1 {
            let dec = self.decrypt_for_view(&restored_item)?;
            if dec.locked {
                return Err(LinuxCoreError::VaultLocked(
                    "vault must be unlocked before restoring an E2EE or vault item".to_string(),
                ));
            }
            decrypted_for_index =
                Some((dec.title.unwrap_or_default(), dec.content.unwrap_or(None)));
        } else if in_vault {
            if restored_item.blob_sha256.is_some() {
                return Err(LinuxCoreError::InvalidInput(
                    "cannot restore unencrypted blob-backed item inside a vault folder".to_string(),
                ));
            }
            let plain_title = restored_item.title.clone();
            let plain_content = restored_item.content_inline.clone();
            let (ph, enc_content, meta_val) = self.encrypt_inline_fields(
                id,
                &plain_title,
                plain_content.as_deref(),
                "vault must be unlocked before restoring into a vault folder",
            )?;
            restored_item.title = ph;
            restored_item.content_inline = enc_content;
            restored_item.encryption_mode = EncryptionMode::E2eeV1;
            restored_item.encryption_meta = Some(meta_val);
            restored_item.ai_index_status = AiIndexStatus::Disabled;
            decrypted_for_index = Some((plain_title, plain_content));
        }

        let tag_ids: Vec<String> = existing_detail.tags.iter().map(|t| t.id.clone()).collect();
        let links: Vec<ItemLink> = existing_detail
            .outgoing_links
            .iter()
            .map(|l| ItemLink {
                source_item_id: l.source_item_id.clone(),
                target_item_id: l.target_item_id.clone(),
                link_type: l.link_type,
                context_snippet: l.context_snippet.clone(),
            })
            .collect();
        self.storage.upsert_item(&restored_item, &tag_ids, &links)?;
        let restored = self
            .storage
            .get_item_detail(id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {id}")))?;
        self.sync_links_for_item(&restored.item)?;
        if let Some((plain_title, plain_content)) = decrypted_for_index {
            self.update_vault_index_for_detail(&restored, plain_title, plain_content)?;
        }
        self.enqueue_item_upsert(&restored, Some(prev_revision), ts)?;
        let view = self.to_item_view_detail(restored)?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()?;
        if self.layout.draft.selected_item_id.as_deref() == Some(id) {
            self.layout.draft.apply_detail(Some(&view));
            self.refresh_selected_revisions()?;
        }
        Ok(view)
    }

    pub fn create_item(
        &mut self,
        input: LinuxItemCreate,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.create_item_with_actor(input, "owner")
    }

    pub fn create_item_with_actor(
        &mut self,
        input: LinuxItemCreate,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.create_item_with_blob_and_actor(input, None, None, actor)
    }

    pub fn create_item_with_blob(
        &mut self,
        input: LinuxItemCreate,
        blob_sha256: Option<String>,
        mime_type: Option<String>,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.create_item_with_blob_and_actor(input, blob_sha256, mime_type, "owner")
    }

    pub fn create_item_with_blob_and_actor(
        &mut self,
        input: LinuxItemCreate,
        blob_sha256: Option<String>,
        mime_type: Option<String>,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let ts = now_ms();
        let item_id = new_uuid()?;
        if let Some(ref sha) = blob_sha256 {
            LinuxBlobService::ensure_valid_sha256(sha)?;
        }
        let folder_is_vault = self.is_vault_folder(input.folder_id.as_deref())?;
        let should_encrypt = input.encrypt || folder_is_vault;
        if should_encrypt && blob_sha256.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "cannot create unencrypted blob-backed item in vault or E2EE mode".to_string(),
            ));
        }
        let tag_ids = self.resolve_or_create_tag_ids(&input.tag_names, ts)?;
        let resolved_mime_type = mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| input.kind.default_mime_type().to_string());

        let (stored_title, stored_content, enc_mode, enc_meta, stored_tags) = if should_encrypt {
            let (ph, enc_content, meta_val) = self.encrypt_inline_fields(
                &item_id,
                &input.title,
                input.content_inline.as_deref(),
                "vault must be unlocked before creating E2EE items",
            )?;
            (
                Some(ph),
                enc_content,
                EncryptionMode::E2eeV1,
                Some(meta_val),
                None,
            )
        } else {
            (
                Some(input.title.clone()),
                input.content_inline.clone(),
                EncryptionMode::None,
                None,
                if input.tag_names.is_empty() {
                    None
                } else {
                    Some(input.tag_names.clone())
                },
            )
        };

        let detail = self.storage.create_item(
            ItemCreate {
                id: Some(item_id.clone()),
                kind: input.kind,
                title: stored_title,
                content_inline: stored_content,
                blob_sha256,
                mime_type: Some(resolved_mime_type),
                metadata: None,
                extracted_text: None,
                folder_id: input.folder_id,
                encryption_mode: enc_mode,
                encryption_meta: enc_meta,
                ai_index_status: None,
                pinned: Some(input.pinned),
                tags: stored_tags,
                tag_ids: if tag_ids.is_empty() {
                    None
                } else {
                    Some(tag_ids)
                },
            },
            actor,
            ts,
        )?;

        self.sync_links_for_item(&detail.item)?;
        self.update_vault_index_for_detail(&detail, input.title, input.content_inline)?;
        self.enqueue_item_upsert(&detail, None, ts)?;
        let reloaded = self.storage.get_item_detail(&item_id)?.unwrap_or(detail);
        let view = self.to_item_view_detail(reloaded)?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()?;
        Ok(view)
    }

    pub fn get_item(&self, id: &str) -> Result<Option<ItemViewDetail>, LinuxCoreError> {
        let Some(detail) = self.storage.get_item_detail(id)? else {
            return Ok(None);
        };
        Ok(Some(self.to_item_view_detail(detail)?))
    }

    pub fn get_item_snapshot(&self, id: &str) -> Result<Option<ItemViewDetail>, LinuxCoreError> {
        let Some(detail) = self.storage.get_item_detail(id)? else {
            return Ok(None);
        };
        Ok(Some(self.to_item_view_detail_snapshot(detail)?))
    }

    pub fn patch_item(
        &mut self,
        id: &str,
        patch: LinuxItemPatch,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        if patch.clear_folder && patch.folder_id.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "clear_folder and folder_id cannot both be set".to_string(),
            ));
        }
        let existing = self
            .storage
            .get_item_detail(id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {id}")))?;
        let effective_folder_id = if patch.clear_folder {
            None
        } else {
            patch
                .folder_id
                .as_deref()
                .or(existing.item.folder_id.as_deref())
        };
        let dest_is_vault = self.is_vault_folder(effective_folder_id)?;
        let was_e2ee = existing.item.encryption_mode == EncryptionMode::E2eeV1;
        let should_be_e2ee = was_e2ee || dest_is_vault;

        if !was_e2ee && dest_is_vault && existing.item.blob_sha256.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "cannot move unencrypted blob-backed item into a vault folder".to_string(),
            ));
        }

        let ts = now_ms();
        let next_tag_ids = patch
            .tag_names
            .as_ref()
            .map(|names| self.resolve_or_create_tag_ids(names, ts))
            .transpose()?;

        let folder_id = if patch.clear_folder {
            Some(None)
        } else {
            patch.folder_id.map(Some)
        };

        let (
            title_patch,
            content_patch,
            enc_mode_patch,
            meta_patch,
            ai_status_patch,
            extracted_patch,
            plain_view,
        ) = if should_be_e2ee {
            let (current_title, current_content) = if was_e2ee {
                let dec = self.decrypt_for_view(&existing.item)?;
                if dec.locked {
                    return Err(LinuxCoreError::VaultLocked(
                        "vault must be unlocked to edit an E2EE item".to_string(),
                    ));
                }
                (dec.title.unwrap_or_default(), dec.content.unwrap_or(None))
            } else {
                (
                    existing.item.title.clone(),
                    existing.item.content_inline.clone(),
                )
            };
            let next_title = patch.title.unwrap_or(current_title);
            let next_content = if patch.clear_content {
                None
            } else if patch.content_inline.is_some() {
                patch.content_inline
            } else {
                current_content
            };
            let (ph, enc_content, meta_val) = self.encrypt_inline_fields(
                &existing.item.id,
                &next_title,
                next_content.as_deref(),
                if was_e2ee {
                    "vault locked"
                } else {
                    "vault must be unlocked before moving items into a vault folder"
                },
            )?;
            (
                Some(ph),
                Some(enc_content),
                if was_e2ee {
                    None
                } else {
                    Some(EncryptionMode::E2eeV1)
                },
                Some(Some(meta_val)),
                if was_e2ee {
                    None
                } else {
                    Some(AiIndexStatus::Disabled)
                },
                if was_e2ee { None } else { Some(None) },
                Some((next_title, next_content)),
            )
        } else {
            let content_p = if patch.clear_content {
                Some(None)
            } else {
                patch.content_inline.map(Some)
            };
            (patch.title, content_p, None, None, None, None, None)
        };

        let item_patch = ItemPatch {
            base_revision: patch.base_revision,
            folder_id,
            kind: None,
            mime_type: None,
            title: title_patch,
            content_inline: content_patch,
            blob_sha256: None,
            metadata: None,
            extracted_text: extracted_patch,
            encryption_mode: enc_mode_patch,
            encryption_meta: meta_patch,
            ai_index_status: ai_status_patch,
            pinned: patch.pinned,
            tags: None,
            tag_ids: next_tag_ids,
        };
        let transitioned_to_e2ee = !was_e2ee && should_be_e2ee;
        let updated = if transitioned_to_e2ee {
            let vmk = self.current_vault_master_key(
                "vault must be unlocked before moving items into a vault folder",
            )?;
            let mutation_id = new_uuid()?;
            self.storage.patch_item_for_vault_transition(
                id,
                item_patch,
                actor,
                ts,
                VaultTransitionOptions {
                    vmk: &vmk,
                    key_id: DEFAULT_VAULT_KEY_ID,
                    client_mutation_id: &mutation_id,
                    fallback_base_revision: None,
                },
            )?
        } else {
            self.storage.patch_item(id, item_patch, actor, ts)?
        };

        self.sync_links_for_item(&updated.item)?;
        if let Some((plain_title, plain_content)) = plain_view {
            self.update_vault_index_for_detail(&updated, plain_title, plain_content)?;
        }
        if !transitioned_to_e2ee {
            self.enqueue_item_upsert(&updated, Some(existing.item.revision), ts)?;
        }
        let view = self.to_item_view_detail(updated)?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()?;
        if self.layout.draft.selected_item_id.as_deref() == Some(id) {
            self.refresh_selected_revisions()?;
        }
        Ok(view)
    }

    pub fn save_dirty_draft(&mut self, actor: &str) -> Result<SaveDraftOutcome, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        if !self.layout.draft.is_dirty() {
            return Ok(SaveDraftOutcome::NoChanges);
        }
        if let Some(conflict) = self.layout.draft.conflict.clone() {
            return Ok(SaveDraftOutcome::ConflictDetected { conflict });
        }
        let Some(item_id) = self.layout.draft.selected_item_id.clone() else {
            return Ok(SaveDraftOutcome::NoChanges);
        };
        let Some(base_revision) = self.layout.draft.base_revision else {
            return Ok(SaveDraftOutcome::NoChanges);
        };
        let title = self.layout.draft.title_draft.clone();
        let content = self.layout.draft.content_draft.clone();

        match self.patch_item(
            &item_id,
            LinuxItemPatch {
                base_revision,
                title: Some(title),
                content_inline: Some(content),
                ..Default::default()
            },
            actor,
        ) {
            Ok(saved) => {
                self.layout.draft.apply_detail(Some(&saved));
                self.refresh_selected_revisions()?;
                Ok(SaveDraftOutcome::Saved(saved))
            }
            Err(LinuxCoreError::Storage(StorageError::RevisionConflict { actual, .. })) => {
                let incoming = self.get_item_snapshot(&item_id)?;
                let conflict = DraftConflict {
                    item_id,
                    base_revision: Some(base_revision),
                    incoming_revision: actual,
                    incoming_title: incoming
                        .as_ref()
                        .map(|d| d.item.title.clone())
                        .unwrap_or_default(),
                    incoming_content: incoming.and_then(|d| d.item.content_inline),
                };
                self.layout.draft.conflict = Some(conflict.clone());
                Ok(SaveDraftOutcome::ConflictDetected { conflict })
            }
            Err(err) => Err(err),
        }
    }

    pub fn resolve_draft_conflict_as_copy(
        &mut self,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let item_id =
            self.layout.draft.selected_item_id.clone().ok_or_else(|| {
                LinuxCoreError::InvalidInput("no active item selected".to_string())
            })?;
        let existing = self
            .storage
            .get_item_detail(&item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        let conflict_title = format!("{} (Conflict Copy)", self.layout.draft.title_draft);
        let conflict_content = Some(self.layout.draft.content_draft.clone());
        let tag_names: Vec<String> = existing.tags.iter().map(|t| t.name.clone()).collect();
        let created = self.create_item_with_actor(
            LinuxItemCreate {
                title: conflict_title,
                kind: existing.item.kind,
                content_inline: conflict_content,
                folder_id: existing.item.folder_id.clone(),
                pinned: false,
                tag_names,
                encrypt: existing.item.encryption_mode == EncryptionMode::E2eeV1,
            },
            actor,
        )?;
        let latest = self.get_item_snapshot(&item_id)?;
        self.layout.draft.apply_detail(latest.as_ref());
        self.refresh_selected_revisions()?;
        Ok(created)
    }

    pub fn delete_item(
        &mut self,
        id: &str,
        permanent: bool,
        actor: &str,
    ) -> Result<(), LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let existing = self
            .storage
            .get_item(id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {id}")))?;
        let ts = now_ms();
        self.storage.delete_item(id, permanent, actor, ts)?;
        {
            let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
            if let Some(idx) = idx_guard.as_mut() {
                idx.remove_item(id)?;
            }
            self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
        }
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type: SyncEntityType::Item,
            entity_id: Some(id.to_string()),
            op: SyncOp::Delete,
            base_revision: Some(existing.revision),
            permanent: Some(permanent),
            data: None,
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        if self.layout.draft.selected_item_id.as_deref() == Some(id) {
            self.layout.draft.select_none();
            self.layout.close_export_sheet();
            self.layout.find_replace.clear(true, false);
            self.clear_selected_revisions();
        }
        self.layout.remove_item_from_navigation(id);
        self.layout.remove_item_from_split(id);
        self.reconcile_split_panes()?;
        if self.share_state.active_item_id.as_deref() == Some(id) {
            self.layout.close_share_sheet();
            self.share_state.reset_for_item_change();
        }
        self.search_state.invalidate_results();
        self.reload_filtered_items()
    }

    pub fn list_item_revisions(&self, item_id: &str) -> Result<Vec<ItemRevision>, LinuxCoreError> {
        Ok(self.storage.list_item_revisions(item_id)?)
    }

    pub fn restore_item_revision(
        &mut self,
        item_id: &str,
        revision: u64,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let existing = self
            .storage
            .get_item(item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        let target_rev = self
            .storage
            .get_item_revision(item_id, revision)?
            .ok_or_else(|| {
                LinuxCoreError::NotFound(format!("item revision not found: {item_id}@{revision}"))
            })?;
        let in_vault = self.is_vault_folder(existing.folder_id.as_deref())?;
        let was_or_is_e2ee = existing.encryption_mode == EncryptionMode::E2eeV1
            || target_rev.encryption_mode == EncryptionMode::E2eeV1
            || in_vault;
        if was_or_is_e2ee && !self.is_vault_unlocked() {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before restoring an E2EE or vault item revision"
                    .to_string(),
            ));
        }

        let ts = now_ms();
        let should_encrypt_plain_rev = (in_vault
            || existing.encryption_mode == EncryptionMode::E2eeV1)
            && target_rev.encryption_mode == EncryptionMode::None;
        if should_encrypt_plain_rev {
            if in_vault && target_rev.blob_sha256.is_some() {
                return Err(LinuxCoreError::InvalidInput(
                    "cannot restore unencrypted blob-backed revision inside a vault folder"
                        .to_string(),
                ));
            }
            let (ph, enc_content, meta_val) = self.encrypt_inline_fields(
                item_id,
                &target_rev.title,
                target_rev.content_inline.as_deref(),
                "vault must be unlocked before restoring into a vault folder",
            )?;
            let transitioned_to_e2ee = existing.encryption_mode == EncryptionMode::None;
            let restored = if existing.deleted_at.is_none() {
                let item_patch = ItemPatch {
                    base_revision: existing.revision,
                    folder_id: None,
                    kind: target_rev.kind,
                    mime_type: target_rev.mime_type,
                    title: Some(ph),
                    content_inline: Some(enc_content),
                    blob_sha256: Some(target_rev.blob_sha256),
                    metadata: Some(target_rev.metadata),
                    extracted_text: Some(None),
                    encryption_mode: Some(EncryptionMode::E2eeV1),
                    encryption_meta: Some(Some(meta_val)),
                    ai_index_status: Some(AiIndexStatus::Disabled),
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                };
                if transitioned_to_e2ee {
                    let vmk = self.current_vault_master_key(
                        "vault must be unlocked before restoring into a vault folder",
                    )?;
                    let mutation_id = new_uuid()?;
                    self.storage.patch_item_for_vault_transition(
                        item_id,
                        item_patch,
                        actor,
                        ts,
                        VaultTransitionOptions {
                            vmk: &vmk,
                            key_id: DEFAULT_VAULT_KEY_ID,
                            client_mutation_id: &mutation_id,
                            fallback_base_revision: None,
                        },
                    )?
                } else {
                    self.storage.patch_item(item_id, item_patch, actor, ts)?
                }
            } else {
                let raw_restored = self
                    .storage
                    .restore_item_revision(item_id, revision, actor, ts)?;
                let item_patch = ItemPatch {
                    base_revision: raw_restored.item.revision,
                    folder_id: None,
                    kind: None,
                    mime_type: None,
                    title: Some(ph),
                    content_inline: Some(enc_content),
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: Some(None),
                    encryption_mode: Some(EncryptionMode::E2eeV1),
                    encryption_meta: Some(Some(meta_val)),
                    ai_index_status: Some(AiIndexStatus::Disabled),
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                };
                let vmk = self.current_vault_master_key(
                    "vault must be unlocked before restoring into a vault folder",
                )?;
                let mutation_id = new_uuid()?;
                self.storage.patch_item_for_vault_transition(
                    item_id,
                    item_patch,
                    actor,
                    ts,
                    VaultTransitionOptions {
                        vmk: &vmk,
                        key_id: DEFAULT_VAULT_KEY_ID,
                        client_mutation_id: &mutation_id,
                        fallback_base_revision: Some(existing.revision),
                    },
                )?
            };
            self.sync_links_for_item(&restored.item)?;
            self.update_vault_index_for_detail(
                &restored,
                target_rev.title,
                target_rev.content_inline,
            )?;
            if !transitioned_to_e2ee && existing.deleted_at.is_none() {
                self.enqueue_item_upsert(&restored, Some(existing.revision), ts)?;
            }
            let view = self.to_item_view_detail(restored)?;
            self.search_state.invalidate_results();
            self.reload_filtered_items()?;
            if self.layout.draft.selected_item_id.as_deref() == Some(item_id) {
                self.refresh_selected_revisions()?;
            }
            return Ok(view);
        }

        if target_rev.encryption_mode == EncryptionMode::E2eeV1 {
            let mut candidate = existing.clone();
            candidate.title = target_rev.title.clone();
            candidate.content_inline = target_rev.content_inline.clone();
            candidate.encryption_mode = target_rev.encryption_mode;
            candidate.encryption_meta = target_rev.encryption_meta.clone();
            let _ = self.decrypt_for_view(&candidate)?;
        }

        let restored = self
            .storage
            .restore_item_revision(item_id, revision, actor, ts)?;
        self.sync_links_for_item(&restored.item)?;
        if restored.item.encryption_mode == EncryptionMode::E2eeV1 {
            let dec = self.decrypt_for_view(&restored.item)?;
            if !dec.locked {
                self.update_vault_index_for_detail(
                    &restored,
                    dec.title.unwrap_or_default(),
                    dec.content.unwrap_or(None),
                )?;
            }
        }
        self.enqueue_item_upsert(&restored, Some(existing.revision), ts)?;
        let view = self.to_item_view_detail(restored)?;
        self.search_state.invalidate_results();
        self.reload_filtered_items()?;
        if self.layout.draft.selected_item_id.as_deref() == Some(item_id) {
            self.refresh_selected_revisions()?;
        }
        Ok(view)
    }

    pub fn restore_selected_item_revision(
        &mut self,
        revision: u64,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.restore_selected_item_revision_with_actor(revision, "owner")
    }

    pub fn restore_selected_item_revision_with_actor(
        &mut self,
        revision: u64,
        actor: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let item_id =
            self.layout.draft.selected_item_id.clone().ok_or_else(|| {
                LinuxCoreError::InvalidInput("no active item selected".to_string())
            })?;
        if self.layout.draft.locked
            || (!self.is_vault_unlocked() && self.is_item_id_vault_isolated(&item_id)?)
        {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before restoring an E2EE or vault item revision"
                    .to_string(),
            ));
        }
        let existing = self
            .storage
            .get_item(&item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        let target_rev = self
            .storage
            .get_item_revision(&item_id, revision)?
            .ok_or_else(|| {
                LinuxCoreError::NotFound(format!("item revision not found: {item_id}@{revision}"))
            })?;
        let in_vault = self.is_vault_folder(existing.folder_id.as_deref())?;
        let was_or_is_e2ee = existing.encryption_mode == EncryptionMode::E2eeV1
            || target_rev.encryption_mode == EncryptionMode::E2eeV1
            || in_vault;
        if was_or_is_e2ee && !self.is_vault_unlocked() {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before restoring an E2EE or vault item revision"
                    .to_string(),
            ));
        }
        if let Some(conflict) = self.layout.draft.conflict.clone() {
            return Err(LinuxCoreError::Conflict(format!(
                "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                conflict.item_id, conflict.base_revision, conflict.incoming_revision
            )));
        }
        match self.save_dirty_draft(actor)? {
            SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
            SaveDraftOutcome::ConflictDetected { conflict } => {
                return Err(LinuxCoreError::Conflict(format!(
                    "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                    conflict.item_id, conflict.base_revision, conflict.incoming_revision
                )));
            }
        }
        let restored = self.restore_item_revision(&item_id, revision, actor)?;
        self.layout.draft.apply_detail(Some(&restored));
        self.layout.reset_cursor_tracking();
        self.refresh_selected_revisions()?;
        self.sync_find_replace_with_active_item(false);
        Ok(restored)
    }

    fn clear_selected_revisions(&mut self) {
        self.selected_revisions.clear();
        self.selected_revisions_vault_locked = false;
    }

    fn refresh_selected_revisions(&mut self) -> Result<(), LinuxCoreError> {
        if self.app_locked {
            self.clear_selected_revisions();
            return Ok(());
        }
        let Some(item_id) = self.layout.draft.selected_item_id.clone() else {
            self.clear_selected_revisions();
            return Ok(());
        };
        if self.layout.draft.locked
            || (!self.is_vault_unlocked() && self.is_item_id_vault_isolated(&item_id)?)
        {
            self.selected_revisions.clear();
            self.selected_revisions_vault_locked = true;
            return Ok(());
        }
        let Some(base_item) = self.storage.get_item(&item_id)? else {
            self.clear_selected_revisions();
            return Ok(());
        };
        let raw = self.storage.list_item_revisions(&item_id)?;
        let mut resolved = Vec::with_capacity(raw.len());
        for mut rev in raw {
            if rev.encryption_mode == EncryptionMode::E2eeV1 {
                if !self.is_vault_unlocked() {
                    self.selected_revisions.clear();
                    self.selected_revisions_vault_locked = true;
                    return Ok(());
                }
                let mut candidate = base_item.clone();
                candidate.id = rev.item_id.clone();
                candidate.title = rev.title.clone();
                candidate.content_inline = rev.content_inline.clone();
                candidate.encryption_mode = rev.encryption_mode;
                candidate.encryption_meta = rev.encryption_meta.clone();
                let dec = self.decrypt_for_view_snapshot(&candidate)?;
                if dec.locked {
                    rev.title = ENCRYPTED_TITLE_PLACEHOLDER.to_string();
                    rev.content_inline = None;
                } else {
                    if let Some(title) = dec.title {
                        rev.title = title;
                    }
                    if let Some(content) = dec.content {
                        rev.content_inline = content;
                    }
                }
            }
            resolved.push(rev);
        }
        self.selected_revisions = resolved;
        self.selected_revisions_vault_locked = false;
        Ok(())
    }

    pub fn get_backlinks(&self, item_id: &str) -> Result<Vec<ItemLinkNeighbor>, LinuxCoreError> {
        Ok(self.storage.get_backlinks(item_id)?)
    }

    pub fn search(
        &self,
        query: &str,
        kind: Option<ItemKind>,
        folder_id: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<LocalSearchHit>, LinuxCoreError> {
        let kinds = kind.into_iter().collect();
        let idx_guard = self.vault_index.lock().expect("vault idx lock");
        let res = self.storage.search_with_vault(
            &LocalSearchQuery {
                query: query.to_string(),
                kinds,
                folder_id: folder_id.map(str::to_string),
                tags: Vec::new(),
                date_field: DateFilterField::default(),
                date_from: None,
                date_to: None,
                limit: limit.max(1),
                offset,
            },
            idx_guard.as_ref(),
        )?;
        Ok(res.results)
    }

    pub fn parse_markdown(&self, source: &str) -> MarkdownDocument {
        MarkdownDocument::parse(source)
    }

    pub fn set_active_theme(&mut self, theme_id: &str) -> Result<ResolvedTheme, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let resolved = self.resolve_theme_by_id(theme_id)?;
        let ts = now_ms();
        let existing_rev = self
            .storage
            .get_config(CONFIG_THEME_ACTIVE)?
            .map(|e| e.revision);
        let entry = self.storage.set_config(
            CONFIG_THEME_ACTIVE,
            Value::String(resolved.id.clone()),
            existing_rev,
            ts,
        )?;
        self.enqueue_config_upsert(CONFIG_THEME_ACTIVE, existing_rev, &entry, ts)?;
        self.config_state
            .bump_config_mutation_epoch(CONFIG_THEME_ACTIVE);
        self.reload_cached_config_state()?;
        self.active_theme = resolved.clone();
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        Ok(resolved)
    }

    pub fn preview_theme(&mut self, theme: ResolvedTheme) {
        self.active_theme = theme;
    }

    pub fn save_custom_theme_draft(
        &mut self,
        draft: &ThemeStudioDraft,
        activate: bool,
    ) -> Result<ResolvedTheme, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let json = draft.to_json()?;
        let resolved = resolve_custom_theme_json(&json)?;
        let key = format!("{CONFIG_THEME_CUSTOM_PREFIX}{}", resolved.id);
        let ts = now_ms();
        let existing_rev = self.storage.get_config(&key)?.map(|e| e.revision);
        let value = serde_json::from_str::<Value>(&json)?;
        let entry = self.storage.set_config(&key, value, existing_rev, ts)?;
        self.enqueue_config_upsert(&key, existing_rev, &entry, ts)?;
        self.config_state.bump_config_mutation_epoch(&key);
        if activate {
            let active_rev = self
                .storage
                .get_config(CONFIG_THEME_ACTIVE)?
                .map(|e| e.revision);
            let active_entry = self.storage.set_config(
                CONFIG_THEME_ACTIVE,
                Value::String(resolved.id.clone()),
                active_rev,
                ts,
            )?;
            self.enqueue_config_upsert(CONFIG_THEME_ACTIVE, active_rev, &active_entry, ts)?;
            self.config_state
                .bump_config_mutation_epoch(CONFIG_THEME_ACTIVE);
            self.active_theme = resolved.clone();
        }
        self.reload_cached_config_state()?;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        Ok(resolved)
    }

    pub fn list_custom_themes(&self) -> Result<Vec<ResolvedTheme>, LinuxCoreError> {
        let entries = self
            .storage
            .list_configs(Some(CONFIG_THEME_CUSTOM_PREFIX))?;
        let mut themes = Vec::new();
        for entry in entries {
            let raw = serde_json::to_string(&entry.value)?;
            if let Ok(resolved) = resolve_custom_theme_json(&raw) {
                themes.push(resolved);
            }
        }
        themes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(themes)
    }

    fn resolve_theme_by_id(&self, theme_id: &str) -> Result<ResolvedTheme, LinuxCoreError> {
        let registry = ThemeRegistry::new();
        if let Ok(theme) = registry.resolve(theme_id) {
            return Ok(theme);
        }
        let custom_key = format!("{CONFIG_THEME_CUSTOM_PREFIX}{theme_id}");
        if let Some(entry) = self.storage.get_config(&custom_key)? {
            let raw = serde_json::to_string(&entry.value)?;
            return Ok(resolve_custom_theme_json(&raw)?);
        }
        Err(LinuxCoreError::NotFound(format!(
            "unknown theme: {theme_id}"
        )))
    }

    pub fn set_keymap_mode(&mut self, mode: KeymapMode) -> Result<(), LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let mode_str = match mode {
            KeymapMode::Default => "default",
            KeymapMode::Vim => "vim",
            KeymapMode::Emacs => "emacs",
        };
        let ts = now_ms();
        let existing_rev = self
            .storage
            .get_config(CONFIG_KEYMAP_MODE)?
            .map(|e| e.revision);
        let entry = self.storage.set_config(
            CONFIG_KEYMAP_MODE,
            Value::String(mode_str.to_string()),
            existing_rev,
            ts,
        )?;
        self.enqueue_config_upsert(CONFIG_KEYMAP_MODE, existing_rev, &entry, ts)?;
        self.config_state
            .bump_config_mutation_epoch(CONFIG_KEYMAP_MODE);
        self.reload_cached_config_state()?;
        self.keymap_mode = mode;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        Ok(())
    }

    pub fn setup_vault(&mut self, passphrase: &str) -> Result<(), LinuxCoreError> {
        let _ = self.setup_vault_with_recovery(passphrase)?;
        Ok(())
    }

    pub fn setup_vault_with_recovery(
        &mut self,
        passphrase: &str,
    ) -> Result<VaultSetupOutput, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        if passphrase.chars().count() < 8 {
            return Err(LinuxCoreError::InvalidInput(
                "vault passphrase must be at least 8 characters".to_string(),
            ));
        }
        let has_salt = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .is_some();
        let has_check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .is_some();
        if has_salt || has_check {
            return Err(LinuxCoreError::Conflict(
                "vault is already configured".to_string(),
            ));
        }
        let bundle = setup_vault_credentials(passphrase, KdfParams::interactive())?;
        let recovery_words: Vec<String> = bundle
            .recovery_key
            .to_words()?
            .into_iter()
            .map(str::to_string)
            .collect();
        let recovery_base32_grouped = bundle.recovery_key.to_base32_grouped();
        let ts = now_ms();
        self.storage
            .set_sync_state(SYNC_STATE_VAULT_SALT, &bundle.vault_kdf_salt, ts)?;
        self.storage
            .set_sync_state(SYNC_STATE_VAULT_CHECK, &bundle.vault_key_check, ts)?;
        self.storage.set_sync_state(
            SYNC_STATE_VAULT_WRAPPED_RECOVERY,
            &bundle.wrapped_vmk_by_recovery,
            ts,
        )?;
        self.storage.set_sync_state(
            LEGACY_SYNC_STATE_VAULT_WRAPPED_RECOVERY,
            &bundle.wrapped_vmk_by_recovery,
            ts,
        )?;
        self.install_vault_index(Some(bundle.vmk))?;
        self.vault_configured = true;
        self.vault_unlocked = true;
        self.pending_vault_rotation_outcome = None;
        self.search_state.invalidate_results();
        Ok(VaultSetupOutput {
            vault_kdf_salt: bundle.vault_kdf_salt,
            vault_key_check: bundle.vault_key_check,
            wrapped_vmk_by_recovery: bundle.wrapped_vmk_by_recovery,
            recovery_words,
            recovery_base32_grouped,
        })
    }

    fn read_wrapped_vmk_recovery(&self) -> Result<Option<String>, LinuxCoreError> {
        if let Some(wrapped) = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
        {
            return Ok(Some(wrapped));
        }
        Ok(self
            .storage
            .get_sync_state(LEGACY_SYNC_STATE_VAULT_WRAPPED_RECOVERY)?)
    }

    fn unwrap_vmk_from_recovery_input(
        &self,
        recovery_input: &str,
    ) -> Result<VaultMasterKey, LinuxCoreError> {
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| LinuxCoreError::VaultLocked("vault is not configured".to_string()))?;
        let wrapped = self.read_wrapped_vmk_recovery()?.ok_or_else(|| {
            LinuxCoreError::VaultLocked("vault recovery payload is missing".to_string())
        })?;
        let rk = Self::parse_recovery_key(recovery_input)?;
        let old_vmk = unwrap_vmk_with_recovery_key(&rk, &wrapped)?;
        if !verify_vault_key_check(&old_vmk, &check)? {
            return Err(LinuxCoreError::Auth(
                "recovery key does not match configured vault".to_string(),
            ));
        }
        Ok(old_vmk)
    }

    pub fn has_recovery_bundle(&self) -> Result<bool, LinuxCoreError> {
        Ok(self.read_wrapped_vmk_recovery()?.is_some())
    }

    pub fn unlock_vault_with_recovery_key(
        &mut self,
        recovery_input: &str,
    ) -> Result<bool, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| LinuxCoreError::VaultLocked("vault is not configured".to_string()))?;
        let wrapped = self.read_wrapped_vmk_recovery()?.ok_or_else(|| {
            LinuxCoreError::VaultLocked("vault recovery payload is missing".to_string())
        })?;
        let rk = Self::parse_recovery_key(recovery_input)?;
        let vmk = match unwrap_vmk_with_recovery_key(&rk, &wrapped) {
            Ok(k) => k,
            Err(_) => return Ok(false),
        };
        if !verify_vault_key_check(&vmk, &check)? {
            return Ok(false);
        }
        self.install_vault_index(Some(vmk.clone()))?;
        self.vault_unlocked = true;
        self.search_state.invalidate_results();
        if !self.restore_sealed_pending_draft(&vmk)?
            && let Some(selected_id) = self.layout.draft.selected_item_id.clone()
        {
            let detail = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(detail.as_ref());
        }
        self.reload_filtered_items()?;
        self.refresh_selected_revisions()?;
        Ok(true)
    }

    pub fn recover_vault_with_recovery_key(
        &mut self,
        recovery_input: &str,
        new_passphrase: &str,
    ) -> Result<VaultSetupOutput, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        if new_passphrase.chars().count() < 8 {
            return Err(LinuxCoreError::InvalidInput(
                "new vault passphrase must be at least 8 characters".to_string(),
            ));
        }
        let old_vmk = self.unwrap_vmk_from_recovery_input(recovery_input)?;

        let new_bundle = setup_vault_credentials(new_passphrase, KdfParams::interactive())?;
        let recovery_words: Vec<String> = new_bundle
            .recovery_key
            .to_words()?
            .into_iter()
            .map(str::to_string)
            .collect();
        let recovery_base32_grouped = new_bundle.recovery_key.to_base32_grouped();
        let next_sealed_draft = match self.sealed_pending_draft.as_ref() {
            Some(sealed) => {
                let decrypted = decrypt_inline_item(
                    &old_vmk,
                    &sealed.item_id,
                    sealed.encrypted.content_inline.as_deref(),
                    &sealed.encrypted.encryption_meta,
                )?;
                let reencrypted = encrypt_inline_item(
                    &new_bundle.vmk,
                    &sealed.encrypted.encryption_meta.key_id,
                    &sealed.item_id,
                    &decrypted.title,
                    decrypted.content_inline.as_deref(),
                )?;
                Some(SealedPendingDraft {
                    item_id: sealed.item_id.clone(),
                    base_revision: sealed.base_revision,
                    encrypted: reencrypted,
                })
            }
            None => None,
        };

        let ts = now_ms();
        self.storage.rotate_vault_key_and_credentials(
            &old_vmk,
            &new_bundle.vmk,
            &[
                (SYNC_STATE_VAULT_SALT, &new_bundle.vault_kdf_salt),
                (SYNC_STATE_VAULT_CHECK, &new_bundle.vault_key_check),
                (
                    SYNC_STATE_VAULT_WRAPPED_RECOVERY,
                    &new_bundle.wrapped_vmk_by_recovery,
                ),
                (
                    LEGACY_SYNC_STATE_VAULT_WRAPPED_RECOVERY,
                    &new_bundle.wrapped_vmk_by_recovery,
                ),
            ],
            "owner",
            ts,
        )?;
        let _ = self.delete_vault_passphrase_from_keyring();
        self.sealed_pending_draft = next_sealed_draft;
        self.install_vault_index(Some(new_bundle.vmk.clone()))?;
        self.vault_configured = true;
        self.vault_unlocked = true;
        self.pending_vault_rotation_outcome = None;
        self.search_state.invalidate_results();
        if !self.restore_sealed_pending_draft(&new_bundle.vmk)?
            && let Some(selected_id) = self.layout.draft.selected_item_id.clone()
        {
            let detail = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(detail.as_ref());
        }
        self.reload_filtered_items()?;
        self.refresh_selected_revisions()?;
        Ok(VaultSetupOutput {
            vault_kdf_salt: new_bundle.vault_kdf_salt,
            vault_key_check: new_bundle.vault_key_check,
            wrapped_vmk_by_recovery: new_bundle.wrapped_vmk_by_recovery,
            recovery_words,
            recovery_base32_grouped,
        })
    }

    pub fn begin_recover_vault_with_remote_sync(
        &mut self,
        recovery_input: &str,
        new_passphrase: &str,
    ) -> Result<LinuxVaultRotationRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        if new_passphrase.chars().count() < 8 {
            return Err(LinuxCoreError::InvalidInput(
                "new vault passphrase must be at least 8 characters".to_string(),
            ));
        }
        let old_vmk = self.unwrap_vmk_from_recovery_input(recovery_input)?;
        if self.layout.draft.is_dirty() {
            match self.save_dirty_draft("owner")? {
                SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
                SaveDraftOutcome::ConflictDetected { conflict } => {
                    return Err(LinuxCoreError::Conflict(format!(
                        "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                        conflict.item_id, conflict.base_revision, conflict.incoming_revision
                    )));
                }
            }
        }
        let engine = if self.is_sync_configured() || self.is_signed_in {
            Some(self.build_sync_engine()?)
        } else {
            None
        };
        let rotation_generation = self
            .vault_rotation_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        self.vault_rotation_in_progress
            .store(true, Ordering::SeqCst);
        self.pending_vault_rotation_outcome = None;
        let ticket = VaultRotationTicket {
            rotation_generation,
            start_vault_lock_gen: self.vault_lock_generation.load(Ordering::SeqCst),
            start_app_lock_gen: self.app_lock_generation.load(Ordering::SeqCst),
        };
        Ok(LinuxVaultRotationRunner {
            ticket,
            engine,
            sync_lock: Arc::clone(&self.sync_lock),
            storage: Arc::clone(&self.storage),
            vault_rotation_in_progress: Arc::clone(&self.vault_rotation_in_progress),
            active_rotation_generation: Arc::clone(&self.vault_rotation_generation),
            old_vmk,
            new_passphrase: new_passphrase.to_string(),
            actor: "linux".to_string(),
            armed: true,
        })
    }

    pub fn finish_recover_vault_with_remote_sync(
        &mut self,
        mut execution: VaultRotationExecution,
    ) -> Result<VaultRotationOutcome, LinuxCoreError> {
        execution.armed = false;
        if self.vault_rotation_generation.load(Ordering::SeqCst)
            == execution.ticket.rotation_generation
        {
            self.vault_rotation_in_progress
                .store(false, Ordering::SeqCst);
        }

        let locked_during_rotation = self.app_locked
            || self.app_lock_generation.load(Ordering::SeqCst)
                != execution.ticket.start_app_lock_gen
            || self.vault_lock_generation.load(Ordering::SeqCst)
                != execution.ticket.start_vault_lock_gen;

        let result = std::mem::replace(
            &mut execution.result,
            Err(LinuxCoreError::Conflict(
                "stale vault rotation execution".to_string(),
            )),
        );
        let new_vmk_opt = execution.new_vmk.take();
        let old_vmk = execution.old_vmk.clone();

        match (result, new_vmk_opt) {
            (Ok(outcome), Some(new_vmk)) => {
                let _ = self.storage.set_sync_state(
                    LEGACY_SYNC_STATE_VAULT_WRAPPED_RECOVERY,
                    &outcome.wrapped_vmk_by_recovery,
                    now_ms(),
                );
                let _ = self.delete_vault_passphrase_from_keyring();
                if let Some(sealed) = self.sealed_pending_draft.take()
                    && let Ok(decrypted) = decrypt_inline_item(
                        &old_vmk,
                        &sealed.item_id,
                        sealed.encrypted.content_inline.as_deref(),
                        &sealed.encrypted.encryption_meta,
                    )
                    && let Ok(reencrypted) = encrypt_inline_item(
                        &new_vmk,
                        &sealed.encrypted.encryption_meta.key_id,
                        &sealed.item_id,
                        &decrypted.title,
                        decrypted.content_inline.as_deref(),
                    )
                {
                    self.sealed_pending_draft = Some(SealedPendingDraft {
                        item_id: sealed.item_id,
                        base_revision: sealed.base_revision,
                        encrypted: reencrypted,
                    });
                }
                self.vault_configured = true;
                self.pending_vault_rotation_outcome =
                    Some(ProtectedVaultRotationOutcome::from_outcome(&outcome));
                self.outbox_pending = self.storage.count_outbox_pending()? as u64;
                self.last_synced_seq = self.storage.last_synced_seq()?;

                if locked_during_rotation {
                    {
                        let mut vmk_guard = self.vault_vmk.lock().expect("vmk lock");
                        *vmk_guard = None;
                    }
                    {
                        let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
                        self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
                        if let Some(idx) = idx_guard.take() {
                            idx.lock();
                        }
                    }
                    self.vault_unlocked = false;
                    self.search_state.strip_vault_hits_on_lock();
                    self.graph_state.strip_vault_on_lock(&self.storage);
                    if let Some(active_id) = self.ai_state.active_item_id.clone()
                        && self.is_item_id_vault_isolated(&active_id).unwrap_or(false)
                    {
                        self.ai_state
                            .prepare_active_item_context(Some(&active_id), true);
                    }
                    if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
                        let detail = self.get_item_snapshot(&selected_id)?;
                        self.layout.draft.reconcile(detail.as_ref());
                    }
                    self.reload_filtered_items()?;
                    self.refresh_selected_revisions()?;
                } else {
                    self.install_vault_index(Some(new_vmk.clone()))?;
                    self.vault_unlocked = true;
                    self.search_state.invalidate_results();
                    if !self.restore_sealed_pending_draft(&new_vmk)?
                        && let Some(selected_id) = self.layout.draft.selected_item_id.clone()
                    {
                        let detail = self.get_item_snapshot(&selected_id)?;
                        if let Some(ref d) = detail
                            && self.layout.draft.is_dirty()
                            && !self.layout.draft.locked
                            && d.item.encryption_mode == EncryptionMode::E2eeV1
                            && !d.decryption_locked
                            && self.layout.draft.clean_title == d.item.title
                            && self.layout.draft.clean_content
                                == d.item.content_inline.clone().unwrap_or_default()
                        {
                            self.layout.draft.base_revision = Some(d.item.revision);
                            self.layout.draft.conflict = None;
                        }
                        self.layout.draft.reconcile(detail.as_ref());
                    }
                    self.reload_filtered_items()?;
                    self.refresh_selected_revisions()?;
                    self.config_state.bump_all_mutation_epochs();
                    self.reload_cached_config_state()?;
                }
                Ok(outcome)
            }
            (Err(err), _) => {
                self.outbox_pending = self.storage.count_outbox_pending().unwrap_or(0) as u64;
                self.last_synced_seq = self.storage.last_synced_seq().unwrap_or(0);
                if !locked_during_rotation && !self.app_locked {
                    let _ = self.refresh_vault_index_if_unlocked();
                    let _ = self.reload_filtered_items();
                    let _ = self.refresh_selected_revisions();
                }
                Err(err)
            }
            (Ok(outcome), None) => Ok(outcome),
        }
    }

    pub fn recover_vault_with_remote_sync(
        &mut self,
        recovery_input: &str,
        new_passphrase: &str,
    ) -> Result<VaultRotationOutcome, LinuxCoreError> {
        let runner = self.begin_recover_vault_with_remote_sync(recovery_input, new_passphrase)?;
        let execution = self.runtime.block_on(runner.run());
        self.finish_recover_vault_with_remote_sync(execution)
    }

    fn parse_recovery_key(raw: &str) -> Result<RecoveryKey, LinuxCoreError> {
        let trimmed = raw.trim();
        if trimmed.split_whitespace().count() == 24 {
            Ok(RecoveryKey::from_mnemonic(trimmed)?)
        } else {
            Ok(RecoveryKey::from_base32(trimmed)?)
        }
    }

    pub fn unlock_vault(&mut self, passphrase: &str) -> Result<bool, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let salt = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .ok_or_else(|| LinuxCoreError::VaultLocked("vault is not configured".to_string()))?;
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| LinuxCoreError::VaultLocked("vault key check is missing".to_string()))?;
        let vmk = derive_vault_master_key(passphrase, &salt)?;
        if !verify_vault_key_check(&vmk, &check)? {
            return Ok(false);
        }
        self.install_vault_index(Some(vmk.clone()))?;
        self.vault_unlocked = true;
        self.search_state.invalidate_results();
        if !self.restore_sealed_pending_draft(&vmk)?
            && let Some(selected_id) = self.layout.draft.selected_item_id.clone()
        {
            let detail = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(detail.as_ref());
        }
        self.reload_filtered_items()?;
        self.refresh_selected_revisions()?;
        self.sync_find_replace_with_active_item(false);
        self.reconcile_split_panes()?;
        Ok(true)
    }

    pub fn lock_vault(&mut self) -> Result<(), LinuxCoreError> {
        self.vault_lock_generation.fetch_add(1, Ordering::SeqCst);
        let sealed_draft = self.seal_dirty_draft_if_needed()?;
        {
            let mut vmk_guard = self.vault_vmk.lock().expect("vmk lock");
            *vmk_guard = None;
        }
        {
            let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
            self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
            if let Some(idx) = idx_guard.take() {
                idx.lock();
            }
        }
        self.vault_unlocked = false;
        self.search_state.strip_vault_hits_on_lock();
        self.graph_state.strip_vault_on_lock(&self.storage);
        self.config_state.reset_for_lock_or_logout();
        self.config_state.sync_endpoint(
            self.current_sync_endpoint(),
            self.current_sync_config_generation(),
        );
        self.reload_cached_config_state()?;
        if let Some(active_id) = self.ai_state.active_item_id.clone()
            && self.is_item_id_vault_isolated(&active_id).unwrap_or(false)
        {
            self.ai_state
                .prepare_active_item_context(Some(&active_id), true);
        }
        if sealed_draft {
            self.layout
                .draft
                .redact_locked(self.layout.draft.base_revision);
        } else if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
            let detail = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(detail.as_ref());
        }
        self.sync_find_replace_with_active_item(false);
        self.reconcile_split_panes()?;
        self.refresh_selected_revisions()?;
        self.reload_filtered_items()
    }

    pub fn store_vault_passphrase_in_keyring(
        &self,
        passphrase: &str,
    ) -> Result<(), LinuxCoreError> {
        Ok(self
            .keyring
            .store_secret(KEYRING_ACCOUNT_VAULT_PASSPHRASE, passphrase)?)
    }

    pub fn delete_vault_passphrase_from_keyring(&self) -> Result<bool, LinuxCoreError> {
        Ok(self
            .keyring
            .delete_secret(KEYRING_ACCOUNT_VAULT_PASSPHRASE)?)
    }

    pub fn unlock_vault_from_keyring(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let Some(passphrase) = self.keyring.load_secret(KEYRING_ACCOUNT_VAULT_PASSPHRASE)? else {
            return Ok(false);
        };
        self.unlock_vault(&passphrase)
    }

    pub fn set_local_pin(&mut self, pin: &str) -> Result<(), LinuxCoreError> {
        let trimmed = pin.trim();
        if trimmed.chars().count() < 4 {
            return Err(LinuxCoreError::InvalidInput(
                "local PIN must be at least 4 characters".to_string(),
            ));
        }
        let phc = hash_pin(trimmed)?;
        self.storage
            .set_sync_state(SYNC_STATE_LOCAL_PIN_HASH, &phc, now_ms())?;
        self.reset_pin_rate_limit_state()?;
        self.pin_configured = true;
        self.app_locked = false;
        Ok(())
    }

    pub fn verify_local_pin(&self, pin: &str) -> Result<bool, LinuxCoreError> {
        let phc = self
            .storage
            .get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?
            .ok_or_else(|| LinuxCoreError::NotFound("local PIN is not configured".to_string()))?;
        Ok(verify_pin(pin, &phc)?)
    }

    pub fn lock_app(&mut self) -> Result<(), LinuxCoreError> {
        if !self.pin_configured {
            return Err(LinuxCoreError::InvalidInput(
                "configure a local PIN before locking the workspace".to_string(),
            ));
        }
        self.app_lock_generation.fetch_add(1, Ordering::SeqCst);
        if self.is_vault_rotation_in_progress() {
            if self.seal_dirty_draft_if_needed().unwrap_or(false) {
                self.layout
                    .draft
                    .redact_locked(self.layout.draft.base_revision);
            }
        } else {
            let _ = self.save_dirty_draft("owner");
        }
        self.layout.close_share_sheet();
        self.layout.close_export_sheet();
        self.layout.close_graph_dialog();
        self.layout.find_replace.clear(true, true);
        self.share_state.reset_for_item_change();
        self.token_state.reset_for_endpoint_or_logout();
        self.passkey_state.reset_for_endpoint_or_logout();
        self.password_state.reset_for_endpoint_or_logout();
        self.search_state.reset_for_lock_or_logout();
        self.graph_state.reset_for_lock_or_logout();
        self.ai_state.reset_for_lock_or_logout();
        self.config_state.reset_for_lock_or_logout();
        self.keymap_overrides_json = None;
        self.active_keymap_overrides_locally_approved = false;
        self.pending_remote_keymap_overrides = None;
        self.app_locked = true;
        self.clear_selected_revisions();
        Ok(())
    }

    pub fn unlock_app_with_pin(&mut self, pin: &str) -> Result<bool, LinuxCoreError> {
        let now = now_ms();
        self.pin_rate_limit = self.load_pin_rate_limit_state()?;
        let remaining = self.pin_rate_limit.remaining_lockout_seconds(now);
        if remaining > 0 {
            let unit = if remaining == 1 { "second" } else { "seconds" };
            return Err(LinuxCoreError::Auth(format!(
                "Too many failed PIN attempts. Try again in {remaining} {unit}."
            )));
        }
        let trimmed = pin.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let verified = self.verify_local_pin(trimmed)?;
        if !verified {
            self.pin_rate_limit.record_failure(now);
            self.persist_pin_rate_limit_state(now)?;
            return Ok(false);
        }
        self.reset_pin_rate_limit_state()?;
        self.app_locked = false;
        self.load_persisted_session_if_unlocked();
        self.config_state.sync_endpoint(
            self.current_sync_endpoint(),
            self.current_sync_config_generation(),
        );
        self.reload_cached_config_state()?;
        if !self.vault_unlocked {
            self.search_state.strip_vault_hits_on_lock();
            self.graph_state.strip_vault_on_lock(&self.storage);
            if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
                let detail = self.get_item_snapshot(&selected_id)?;
                self.layout.draft.reconcile(detail.as_ref());
            }
            self.reload_filtered_items()?;
        }
        self.refresh_selected_revisions()?;
        self.sync_find_replace_with_active_item(false);
        self.reconcile_split_panes()?;
        Ok(true)
    }

    pub fn store_local_pin_in_keyring(&self, pin: &str) -> Result<(), LinuxCoreError> {
        Ok(self.keyring.store_secret(KEYRING_ACCOUNT_LOCAL_PIN, pin)?)
    }

    pub fn unlock_app_from_keyring(&mut self) -> Result<bool, LinuxCoreError> {
        let Some(pin) = self.keyring.load_secret(KEYRING_ACCOUNT_LOCAL_PIN)? else {
            return Ok(false);
        };
        self.unlock_app_with_pin(&pin)
    }

    pub fn store_sync_token_in_keyring(&self, token: &str) -> Result<(), LinuxCoreError> {
        Ok(self
            .keyring
            .store_secret(KEYRING_ACCOUNT_SYNC_TOKEN, token)?)
    }

    pub fn load_sync_token_from_keyring(&self) -> Result<Option<String>, LinuxCoreError> {
        Ok(self.keyring.load_secret(KEYRING_ACCOUNT_SYNC_TOKEN)?)
    }

    pub fn delete_sync_token_from_keyring(&self) -> Result<bool, LinuxCoreError> {
        Ok(self.keyring.delete_secret(KEYRING_ACCOUNT_SYNC_TOKEN)?)
    }

    pub fn configure_sync(
        &self,
        base_url: &str,
        bearer_token: Option<String>,
    ) -> Result<(), LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let normalized = EndpointValidator::normalize(base_url)?;
        let mut guard = self.sync_config.lock().expect("sync config lock");
        let changed = guard
            .as_ref()
            .is_none_or(|prev| prev.base_url != normalized || prev.bearer_token != bearer_token);
        *guard = Some(SyncConfiguration {
            base_url: normalized,
            bearer_token,
        });
        if changed {
            self.sync_config_generation.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    pub fn configure_pat(&mut self, endpoint: &str, token: &str) -> Result<(), LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let normalized = EndpointValidator::normalize(endpoint)?;
        let trimmed_tok = token.trim();
        if trimmed_tok.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "bearer token must not be empty".to_string(),
            ));
        }
        self.apply_authenticated_session(&normalized, trimmed_tok, "PAT Owner")
    }

    pub fn login_with_password(
        &mut self,
        endpoint: &str,
        username: &str,
        password: &str,
    ) -> Result<AuthSessionResponse, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let normalized = EndpointValidator::normalize(endpoint)?;
        let client = AuthHttpClient::new();
        let session = self.runtime.block_on(client.login_with_password(
            &normalized,
            username,
            password,
            Some("Typica Linux"),
        ))?;
        self.apply_authenticated_session(&normalized, &session.token, &session.owner.username)?;
        Ok(session)
    }

    pub fn setup_owner(
        &mut self,
        endpoint: &str,
        username: &str,
        password: &str,
        bootstrap_secret: Option<&str>,
    ) -> Result<AuthSessionResponse, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let normalized = EndpointValidator::normalize(endpoint)?;
        let client = AuthHttpClient::new();
        let session = self.runtime.block_on(client.setup_owner(
            &normalized,
            username,
            password,
            bootstrap_secret,
            Some("Typica Linux"),
        ))?;
        self.apply_authenticated_session(&normalized, &session.token, &session.owner.username)?;
        Ok(session)
    }

    pub fn logout_sync(&mut self) -> Result<(), LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        if let Some(endpoint) = self.auth_endpoint_url.clone()
            && let Ok(Some(token)) = self.load_sync_token_from_keyring()
        {
            let client = AuthHttpClient::new();
            let _ = self.runtime.block_on(client.logout(&endpoint, &token));
        }
        let _ = self.delete_sync_token_from_keyring()?;
        *self.sync_config.lock().expect("sync config lock") = None;
        self.sync_config_generation.fetch_add(1, Ordering::SeqCst);
        let _ = self.storage.delete_sync_state(SYNC_STATE_AUTH_USERNAME)?;
        self.signed_in_username = None;
        self.is_signed_in = false;
        self.layout.close_share_sheet();
        self.layout.close_export_sheet();
        self.layout.close_graph_dialog();
        self.layout.find_replace.clear(true, true);
        self.share_state.reset_for_item_change();
        self.token_state.reset_for_endpoint_or_logout();
        self.passkey_state.reset_for_endpoint_or_logout();
        self.password_state.reset_for_endpoint_or_logout();
        self.search_state.reset_for_lock_or_logout();
        self.graph_state.reset_for_lock_or_logout();
        self.ai_state.reset_for_lock_or_logout();
        self.config_state.reset_for_lock_or_logout();
        Ok(())
    }

    pub fn get_cached_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>, LinuxCoreError> {
        let guard = self.blob_cache.lock().expect("blob cache lock");
        Ok(guard.get(&self.storage, sha256, now_ms())?)
    }

    pub fn is_blob_cached(&self, sha256: &str) -> Result<bool, LinuxCoreError> {
        let guard = self.blob_cache.lock().expect("blob cache lock");
        Ok(guard.get_path(&self.storage, sha256, now_ms())?.is_some())
    }

    fn apply_authenticated_session(
        &mut self,
        normalized_endpoint: &str,
        token: &str,
        username: &str,
    ) -> Result<(), LinuxCoreError> {
        let previous_endpoint = self.resolve_share_endpoint().ok();
        let active_share_endpoint = self
            .share_state
            .active_endpoint()
            .and_then(|ep| EndpointValidator::normalize(ep).ok());
        let active_token_endpoint = self
            .token_state
            .active_endpoint()
            .and_then(|ep| EndpointValidator::normalize(ep).ok());
        let active_passkey_endpoint = self
            .passkey_state
            .active_endpoint()
            .and_then(|ep| EndpointValidator::normalize(ep).ok());
        let active_password_endpoint = self
            .password_state
            .active_endpoint()
            .and_then(|ep| EndpointValidator::normalize(ep).ok());
        self.store_sync_token_in_keyring(token)?;
        let ts = now_ms();
        self.storage
            .set_sync_state(SYNC_STATE_AUTH_ENDPOINT, normalized_endpoint, ts)?;
        self.storage
            .set_sync_state(SYNC_STATE_AUTH_USERNAME, username, ts)?;
        self.auth_endpoint_url = Some(normalized_endpoint.to_string());
        self.signed_in_username = Some(username.to_string());
        self.is_signed_in = true;
        self.configure_sync(normalized_endpoint, Some(token.to_string()))?;
        let endpoint_changed = previous_endpoint
            .as_deref()
            .is_some_and(|prev| prev != normalized_endpoint);
        if endpoint_changed
            || active_share_endpoint
                .as_deref()
                .is_some_and(|active| active != normalized_endpoint)
        {
            self.layout.close_share_sheet();
            self.share_state.reset_for_item_change();
        }
        if endpoint_changed {
            self.layout.close_graph_dialog();
            self.search_state.reset_for_lock_or_logout();
            self.graph_state.reset_for_lock_or_logout();
            self.ai_state.reset_for_lock_or_logout();
            self.config_state.reset_for_lock_or_logout();
            self.config_state.sync_endpoint(
                Some(normalized_endpoint.to_string()),
                self.current_sync_config_generation(),
            );
            let _ = self.reload_cached_config_state();
        }
        if endpoint_changed
            || active_token_endpoint
                .as_deref()
                .is_some_and(|active| active != normalized_endpoint)
        {
            self.token_state.reset_for_endpoint_or_logout();
        } else {
            self.token_state.clear_revealed_token();
        }
        if endpoint_changed
            || active_passkey_endpoint
                .as_deref()
                .is_some_and(|active| active != normalized_endpoint)
        {
            self.passkey_state.reset_for_endpoint_or_logout();
        } else {
            self.passkey_state.clear_messages();
        }
        if endpoint_changed
            || active_password_endpoint
                .as_deref()
                .is_some_and(|active| active != normalized_endpoint)
        {
            self.password_state.reset_for_endpoint_or_logout();
        } else {
            self.password_state.clear_messages();
        }
        Ok(())
    }

    fn load_persisted_session_if_unlocked(&mut self) {
        if self.app_locked {
            self.is_signed_in = false;
            return;
        }
        let Some(endpoint) = self.auth_endpoint_url.clone() else {
            self.is_signed_in = false;
            return;
        };
        if let Ok(normalized) = EndpointValidator::normalize(&endpoint)
            && let Ok(Some(token)) = self.load_sync_token_from_keyring()
            && !token.trim().is_empty()
        {
            self.is_signed_in = true;
            let _ = self.configure_sync(&normalized, Some(token));
        } else {
            self.is_signed_in = false;
        }
    }

    fn load_pin_rate_limit_state(&self) -> Result<PinRateLimitState, LinuxCoreError> {
        let Some(raw) = self.storage.get_sync_state(SYNC_STATE_PIN_RATE_LIMIT)? else {
            return Ok(PinRateLimitState::default());
        };
        Ok(serde_json::from_str(&raw).unwrap_or_default())
    }

    fn persist_pin_rate_limit_state(&self, ts: i64) -> Result<(), LinuxCoreError> {
        let json = serde_json::to_string(&self.pin_rate_limit)?;
        self.storage
            .set_sync_state(SYNC_STATE_PIN_RATE_LIMIT, &json, ts)?;
        Ok(())
    }

    fn reset_pin_rate_limit_state(&mut self) -> Result<(), LinuxCoreError> {
        self.pin_rate_limit.reset();
        let _ = self.storage.delete_sync_state(SYNC_STATE_PIN_RATE_LIMIT)?;
        Ok(())
    }

    pub fn register_local_blob(
        &self,
        mime_type: &str,
        bytes: &[u8],
        pinned: bool,
    ) -> Result<String, LinuxCoreError> {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let sha = hex::encode(hasher.finalize());
        let ts = now_ms();
        let resolved_mime = {
            let trimmed = mime_type.trim();
            if trimmed.is_empty() {
                "application/octet-stream".to_string()
            } else {
                trimmed.to_string()
            }
        };
        {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            let _ = guard.put(&self.storage, Some(&sha), bytes, pinned, ts)?;
        }
        let existing_meta = self.storage.get_blob_meta(&sha)?;
        self.storage.upsert_blob_meta(&BlobMeta {
            sha256: sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&sha)?,
            mime_type: resolved_mime,
            byte_size: bytes.len() as u64,
            is_encrypted: existing_meta.as_ref().is_some_and(|m| m.is_encrypted),
            thumb_r2_key: existing_meta.and_then(|m| m.thumb_r2_key),
            created_at: ts,
        })?;
        Ok(sha)
    }

    pub fn get_blob_meta(&self, sha256: &str) -> Result<Option<BlobMeta>, LinuxCoreError> {
        LinuxBlobService::ensure_valid_sha256(sha256)?;
        Ok(self.storage.get_blob_meta(sha256)?)
    }

    pub fn prepare_blob_service(&self) -> Result<LinuxBlobService, LinuxCoreError> {
        let client = self.build_sync_http_client()?;
        let vault_vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        Ok(LinuxBlobService {
            storage: self.storage.clone(),
            blob_cache: self.blob_cache.clone(),
            client,
            vault_vmk,
        })
    }

    pub fn upload_blob(&self, sha256: &str) -> Result<(), LinuxCoreError> {
        let service = self.prepare_blob_service()?;
        self.runtime.block_on(service.upload_blob(sha256))
    }

    pub fn fetch_blob(&self, sha256: &str, pinned: bool) -> Result<Vec<u8>, LinuxCoreError> {
        let service = self.prepare_blob_service()?;
        self.runtime.block_on(service.fetch_blob(sha256, pinned))
    }

    pub fn upload_blob_thumbnail(
        &self,
        sha256: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> Result<(), LinuxCoreError> {
        let service = self.prepare_blob_service()?;
        self.runtime
            .block_on(service.upload_blob_thumbnail(sha256, bytes, mime_type))
    }

    pub fn fetch_blob_thumbnail(&self, sha256: &str) -> Result<Option<Vec<u8>>, LinuxCoreError> {
        let service = self.prepare_blob_service()?;
        self.runtime.block_on(service.fetch_blob_thumbnail(sha256))
    }

    pub fn pull_now(&mut self) -> Result<SyncReport, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let prev_seq = self.storage.last_synced_seq()?;
        let engine = self.build_sync_engine()?;
        let sync_lock = Arc::clone(&self.sync_lock);
        let rep = match self.runtime.block_on(async move {
            let _sync_guard = sync_lock.lock().await;
            engine.pull_now().await
        }) {
            Ok(rep) => {
                if Self::pull_mutated_items_or_tags(&rep) {
                    self.refresh_vault_index_if_unlocked()?;
                }
                rep
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                if self.has_pending_sync_config_changes(prev_seq) {
                    self.config_state.bump_all_mutation_epochs();
                    let _ = self.reload_cached_config_state();
                }
                return Err(err.into());
            }
        };
        if Self::pull_mutated_items_or_tags(&rep) || rep.entries_applied > 0 {
            self.search_state.invalidate_results();
        }
        if rep.configs_upserted > 0
            || rep.configs_deleted > 0
            || !rep.deleted_config_keys.is_empty()
            || !rep.recreated_config_keys.is_empty()
            || rep.entries_applied > 0
            || self.has_pending_sync_config_changes(prev_seq)
        {
            self.config_state.bump_all_mutation_epochs();
            self.reload_cached_config_state()?;
        }
        self.reload_filtered_items()?;
        if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
            let latest = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(latest.as_ref());
        }
        self.reconcile_split_panes()?;
        self.refresh_selected_revisions()?;
        Ok(SyncReport {
            pulled_changes: rep.entries_applied as u64,
            pushed_acked: 0,
            pushed_rejected: 0,
            last_synced_seq: self.last_synced_seq,
            outbox_pending: self.outbox_pending,
        })
    }

    pub fn push_now(&mut self) -> Result<SyncReport, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let prev_seq = self.storage.last_synced_seq()?;
        let engine = self.build_sync_engine()?;
        let sync_lock = Arc::clone(&self.sync_lock);
        let rep = match self.runtime.block_on(async move {
            let _sync_guard = sync_lock.lock().await;
            engine.push_now().await
        }) {
            Ok(rep) => {
                if rep.applied_count > 0 || rep.conflict_count > 0 {
                    self.refresh_vault_index_if_unlocked()?;
                }
                rep
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                if self.has_pending_sync_config_changes(prev_seq) {
                    self.config_state.bump_all_mutation_epochs();
                    let _ = self.reload_cached_config_state();
                }
                return Err(err.into());
            }
        };
        if rep.applied_count > 0
            || rep.conflict_count > 0
            || self.has_pending_sync_config_changes(prev_seq)
        {
            self.config_state.bump_all_mutation_epochs();
            self.reload_cached_config_state()?;
        }
        self.reload_filtered_items()?;
        if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
            let latest = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(latest.as_ref());
        }
        self.reconcile_split_panes()?;
        self.refresh_selected_revisions()?;
        Ok(SyncReport {
            pulled_changes: 0,
            pushed_acked: rep.applied_count as u64,
            pushed_rejected: rep.mutations_processed.saturating_sub(rep.applied_count) as u64,
            last_synced_seq: self.last_synced_seq,
            outbox_pending: self.outbox_pending,
        })
    }

    pub fn begin_watch_sync(&self) -> Result<LinuxWatchRunner, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let engine = Arc::new(self.build_sync_engine()?);
        Ok(LinuxWatchRunner {
            engine,
            sync_lock: Arc::clone(&self.sync_lock),
            storage: self.storage.clone(),
            vault_vmk: self.vault_vmk.clone(),
            vault_index: self.vault_index.clone(),
            vault_index_generation: self.vault_index_generation.clone(),
        })
    }

    pub fn finish_watch_sync(
        &mut self,
        outcome: Result<WatchRunOutcome, LinuxCoreError>,
    ) -> Result<WatchReport, LinuxCoreError> {
        let prev_synced_seq = self.last_synced_seq;
        let res = match outcome {
            Ok(res) => res,
            Err(err) => {
                if self.has_pending_sync_config_changes(prev_synced_seq) {
                    self.config_state.bump_all_mutation_epochs();
                    let _ = self.reload_cached_config_state();
                }
                return Err(err);
            }
        };
        self.reload_filtered_items()?;
        if res.report.last_synced_seq != prev_synced_seq || res.report.pulls_run > 0 {
            self.search_state.invalidate_results();
        }
        if res.report.last_synced_seq != prev_synced_seq
            || res.report.pulls_run > 0
            || res.report.pushes_run > 0
            || self.has_pending_sync_config_changes(prev_synced_seq)
        {
            self.config_state.bump_all_mutation_epochs();
        }
        self.reload_cached_config_state()?;
        if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
            let latest = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(latest.as_ref());
        }
        self.reconcile_split_panes()?;
        self.refresh_selected_revisions()?;
        Ok(res.report)
    }

    pub fn watch_sync_once(
        &mut self,
        max_events: Option<u64>,
        timeout_secs: Option<u64>,
        pull_only: bool,
    ) -> Result<WatchReport, LinuxCoreError> {
        let runner = self.begin_watch_sync()?;
        let outcome = self
            .runtime
            .block_on(runner.run(max_events, timeout_secs, pull_only));
        self.finish_watch_sync(outcome)
    }

    pub fn begin_sync_now(&self) -> Result<LinuxSyncRunner, LinuxCoreError> {
        self.ensure_not_vault_rotating()?;
        let engine = self.build_sync_engine()?;
        Ok(LinuxSyncRunner {
            engine,
            sync_lock: Arc::clone(&self.sync_lock),
            storage: self.storage.clone(),
            vault_vmk: self.vault_vmk.clone(),
            vault_index: self.vault_index.clone(),
            vault_index_generation: self.vault_index_generation.clone(),
        })
    }

    pub fn finish_sync_now(
        &mut self,
        outcome: Result<SyncRunOutcome, LinuxCoreError>,
    ) -> Result<SyncReport, LinuxCoreError> {
        let prev_synced_seq = self.last_synced_seq;
        let res = match outcome {
            Ok(res) => res,
            Err(err) => {
                if self.has_pending_sync_config_changes(prev_synced_seq) {
                    self.config_state.bump_all_mutation_epochs();
                    let _ = self.reload_cached_config_state();
                }
                return Err(err);
            }
        };
        self.reload_filtered_items()?;
        if res.pulled_changes > 0 || self.last_synced_seq != prev_synced_seq {
            self.search_state.invalidate_results();
        }
        if res.pulled_changes > 0
            || res.pushed_acked > 0
            || self.last_synced_seq != prev_synced_seq
            || self.has_pending_sync_config_changes(prev_synced_seq)
        {
            self.config_state.bump_all_mutation_epochs();
        }
        self.reload_cached_config_state()?;
        if let Some(selected_id) = self.layout.draft.selected_item_id.clone() {
            let latest = self.get_item_snapshot(&selected_id)?;
            self.layout.draft.reconcile(latest.as_ref());
        }
        self.reconcile_split_panes()?;
        self.refresh_selected_revisions()?;
        Ok(SyncReport {
            pulled_changes: res.pulled_changes,
            pushed_acked: res.pushed_acked,
            pushed_rejected: res.pushed_rejected,
            last_synced_seq: self.last_synced_seq,
            outbox_pending: self.outbox_pending,
        })
    }

    pub fn sync_now(&mut self) -> Result<SyncReport, LinuxCoreError> {
        let runner = self.begin_sync_now()?;
        let outcome = self.runtime.block_on(runner.run());
        self.finish_sync_now(outcome)
    }

    fn resolve_active_theme(&self) -> Result<ResolvedTheme, LinuxCoreError> {
        if let Some(entry) = self.storage.get_config(CONFIG_THEME_ACTIVE)?
            && let Some(id) = entry.value.as_str()
            && let Ok(theme) = self.resolve_theme_by_id(id)
        {
            return Ok(theme);
        }
        builtin_presets().into_iter().next().ok_or_else(|| {
            LinuxCoreError::NotFound("no built-in theme presets available".to_string())
        })
    }

    fn resolve_keymap_mode(&self) -> Result<KeymapMode, LinuxCoreError> {
        let entry = self
            .storage
            .get_config(CONFIG_KEYMAP_MODE)?
            .or(self.storage.get_config(LEGACY_KEYMAP_MODE_CONFIG_KEY)?);
        if let Some(entry) = entry
            && let Some(mode_str) = entry.value.as_str()
        {
            return Ok(match mode_str {
                "vim" => KeymapMode::Vim,
                "emacs" => KeymapMode::Emacs,
                _ => KeymapMode::Default,
            });
        }
        Ok(KeymapMode::Default)
    }

    fn load_persisted_keymap_approval_state(&self) -> PersistedKeymapApprovalState {
        self.storage
            .get_sync_state(SYNC_STATE_KEYMAP_APPROVAL)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_persisted_keymap_approval_state(
        &self,
        state: &PersistedKeymapApprovalState,
    ) -> Result<(), LinuxCoreError> {
        let json = serde_json::to_string(state)?;
        self.storage
            .set_sync_state(SYNC_STATE_KEYMAP_APPROVAL, &json, now_ms())?;
        Ok(())
    }

    fn canonical_keymap_payload_digest(raw_json: &str) -> String {
        let trimmed = raw_json.trim();
        let canonical_bytes = match serde_json::from_str::<Value>(trimmed) {
            Ok(val) => serde_json::to_vec(&val).unwrap_or_else(|_| trimmed.as_bytes().to_vec()),
            Err(_) => trimmed.as_bytes().to_vec(),
        };
        hex::encode(Sha256::digest(&canonical_bytes))
    }

    fn apply_keymap_overrides_from_storage(
        &mut self,
        is_local_save: bool,
    ) -> Result<(), LinuxCoreError> {
        let entry = self.storage.get_config(CONFIG_KEYMAP_OVERRIDES)?;
        let mut state = self.load_persisted_keymap_approval_state();
        let Some(entry) = entry else {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = None;
            self.active_keymap_overrides_locally_approved = false;
            state.approved_overrides_json = None;
            state.active_overrides_locally_approved = false;
            state.pending_local_save_payload_digest = None;
            let _ = self.save_persisted_keymap_approval_state(&state);
            return Ok(());
        };
        let raw = serde_json::to_string(&entry.value)?;
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() || trimmed == "null" {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = None;
            self.active_keymap_overrides_locally_approved = false;
            state.approved_overrides_json = None;
            state.active_overrides_locally_approved = false;
            state.pending_local_save_payload_digest = None;
            let _ = self.save_persisted_keymap_approval_state(&state);
            return Ok(());
        }
        if validate_keymap_overrides_json(&trimmed).is_err() {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = state.approved_overrides_json;
            self.active_keymap_overrides_locally_approved = state.active_overrides_locally_approved;
            return Ok(());
        }

        let digest = Self::canonical_keymap_payload_digest(&trimmed);
        let record = KeymapApprovalRecord {
            revision: entry.revision,
            payload_digest: digest.clone(),
        };
        let has_pending_outbox = self
            .storage
            .has_pending_config_outbox(CONFIG_KEYMAP_OVERRIDES)
            .unwrap_or(false);

        if is_local_save {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = Some(trimmed.clone());
            self.active_keymap_overrides_locally_approved = true;
            state.approved = Some(record);
            state.rejected = None;
            state.approved_overrides_json = Some(trimmed);
            state.active_overrides_locally_approved = true;
            state.pending_local_save_payload_digest = if has_pending_outbox {
                Some(digest)
            } else {
                None
            };
            let _ = self.save_persisted_keymap_approval_state(&state);
            return Ok(());
        }

        if state.pending_local_save_payload_digest.as_deref() == Some(digest.as_str()) {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = Some(trimmed.clone());
            self.active_keymap_overrides_locally_approved = true;
            state.approved = Some(record);
            state.rejected = None;
            state.approved_overrides_json = Some(trimmed);
            state.active_overrides_locally_approved = true;
            if !has_pending_outbox {
                state.pending_local_save_payload_digest = None;
            }
            let _ = self.save_persisted_keymap_approval_state(&state);
            return Ok(());
        }

        let sensitive_commands =
            list_sensitive_remote_keymap_commands(&trimmed).unwrap_or_default();
        let is_remote_valid_unapproved =
            validate_remote_keymap_overrides_json(&trimmed, false).is_ok();

        if is_remote_valid_unapproved && sensitive_commands.is_empty() {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = Some(trimmed.clone());
            self.active_keymap_overrides_locally_approved = false;
            state.approved_overrides_json = Some(trimmed);
            state.active_overrides_locally_approved = false;
            if !has_pending_outbox {
                state.pending_local_save_payload_digest = None;
            }
            let _ = self.save_persisted_keymap_approval_state(&state);
            return Ok(());
        }

        if state.approved.as_ref() == Some(&record) {
            if validate_remote_keymap_overrides_json(&trimmed, true).is_ok() {
                self.pending_remote_keymap_overrides = None;
                self.keymap_overrides_json = Some(trimmed.clone());
                self.active_keymap_overrides_locally_approved = true;
                state.approved_overrides_json = Some(trimmed);
                state.active_overrides_locally_approved = true;
                if !has_pending_outbox {
                    state.pending_local_save_payload_digest = None;
                }
                let _ = self.save_persisted_keymap_approval_state(&state);
            } else {
                self.pending_remote_keymap_overrides = None;
                self.keymap_overrides_json = state.approved_overrides_json;
                self.active_keymap_overrides_locally_approved =
                    state.active_overrides_locally_approved;
            }
            return Ok(());
        }

        if state.rejected.as_ref() == Some(&record) {
            self.pending_remote_keymap_overrides = None;
            self.keymap_overrides_json = state.approved_overrides_json.clone();
            self.active_keymap_overrides_locally_approved = state.active_overrides_locally_approved;
            if !has_pending_outbox && state.pending_local_save_payload_digest.is_some() {
                state.pending_local_save_payload_digest = None;
                let _ = self.save_persisted_keymap_approval_state(&state);
            }
            return Ok(());
        }

        if !has_pending_outbox && state.pending_local_save_payload_digest.is_some() {
            state.pending_local_save_payload_digest = None;
            let _ = self.save_persisted_keymap_approval_state(&state);
        }
        self.pending_remote_keymap_overrides = Some(PendingRemoteKeymapOverrides {
            value_json: trimmed,
            revision: entry.revision,
            updated_at: entry.updated_at,
            payload_digest: digest,
            sensitive_commands,
        });
        self.keymap_overrides_json = state.approved_overrides_json;
        self.active_keymap_overrides_locally_approved = state.active_overrides_locally_approved;
        Ok(())
    }

    fn refresh_derived_keymap_state(&mut self) -> Result<(), LinuxCoreError> {
        self.refresh_derived_keymap_state_with_local_save(false)
    }

    fn refresh_derived_keymap_state_with_local_save(
        &mut self,
        is_local_save: bool,
    ) -> Result<(), LinuxCoreError> {
        self.keymap_mode = self.resolve_keymap_mode()?;
        self.apply_keymap_overrides_from_storage(is_local_save)
    }

    fn enqueue_entity_mutation(
        &self,
        entity_type: SyncEntityType,
        entity_id: String,
        op: SyncOp,
        permanent: Option<bool>,
        data: Option<Value>,
        ts: i64,
    ) -> Result<(), LinuxCoreError> {
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type,
            entity_id: Some(entity_id),
            op,
            base_revision: None,
            permanent,
            data,
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        Ok(())
    }

    fn ensure_folder_move_preserves_vault_isolation(
        &self,
        folder_id: &str,
        new_parent_id: &str,
    ) -> Result<(), LinuxCoreError> {
        let trimmed_parent = new_parent_id.trim();
        if trimmed_parent.is_empty() || trimmed_parent == folder_id {
            return Ok(());
        }
        if !self.storage.is_vault_folder(Some(trimmed_parent))?
            || self.storage.is_vault_folder(Some(folder_id))?
        {
            return Ok(());
        }
        let all_folders = self.storage.list_folders(None, true)?;
        let mut subtree = Vec::new();
        let mut visited = HashSet::new();
        let mut queue = vec![folder_id.to_owned()];
        while let Some(cur) = queue.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            subtree.push(cur.clone());
            for f in &all_folders {
                if f.parent_id.as_deref() == Some(cur.as_str()) {
                    queue.push(f.id.clone());
                }
            }
        }
        for fid in subtree {
            let unencrypted = self.storage.list_items(&ItemFilter {
                folder_id: Some(fid),
                encryption_mode: Some(EncryptionMode::None),
                include_deleted: true,
                limit: 1,
                offset: 0,
                ..Default::default()
            })?;
            if !unencrypted.is_empty() {
                return Err(LinuxCoreError::InvalidInput(
                    "cannot move folder containing unencrypted items into a vault folder"
                        .to_string(),
                ));
            }
        }
        Ok(())
    }

    fn enqueue_config_upsert(
        &self,
        key: &str,
        base_revision: Option<u64>,
        entry: &typica_model::ConfigEntry,
        ts: i64,
    ) -> Result<(), LinuxCoreError> {
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type: SyncEntityType::Config,
            entity_id: Some(key.to_string()),
            op: SyncOp::Upsert,
            base_revision,
            permanent: None,
            data: Some(serde_json::to_value(entry)?),
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        Ok(())
    }

    fn resolve_or_create_tag_ids(
        &self,
        names: &[String],
        ts: i64,
    ) -> Result<Vec<String>, LinuxCoreError> {
        let mut ids = Vec::new();
        for raw in names {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(existing) = self.storage.get_tag_by_name(trimmed)?
                && existing.deleted_at.is_none()
            {
                if !ids.contains(&existing.id) {
                    ids.push(existing.id);
                }
            } else {
                let created = self.storage.create_tag(None, trimmed, None, ts)?;
                let created_id = created.id.clone();
                if !ids.contains(&created_id) {
                    ids.push(created_id.clone());
                }
                let mutation = PushMutation {
                    client_mutation_id: new_uuid()?,
                    entity_type: SyncEntityType::Tag,
                    entity_id: Some(created_id),
                    op: SyncOp::Upsert,
                    base_revision: None,
                    permanent: None,
                    data: Some(json!({
                        "id": created.id,
                        "name": created.name,
                        "color": created.color
                    })),
                    payload: None,
                };
                self.storage.enqueue_outbox(&mutation, ts)?;
            }
        }
        Ok(ids)
    }

    fn list_all_items(&self, mut filter: ItemFilter) -> Result<Vec<Item>, LinuxCoreError> {
        const PAGE_SIZE: usize = 200;
        let mut all = Vec::new();
        let mut offset = 0usize;
        loop {
            filter.limit = PAGE_SIZE;
            filter.offset = offset;
            let page = self.storage.list_items(&filter)?;
            let count = page.len();
            all.extend(page);
            if count < PAGE_SIZE {
                break;
            }
            offset += count;
        }
        Ok(all)
    }

    fn is_vault_folder(&self, folder_id: Option<&str>) -> Result<bool, LinuxCoreError> {
        let mut current = folder_id.map(str::to_string);
        let mut visited = HashSet::new();
        while let Some(fid) = current {
            if !visited.insert(fid.clone()) {
                break;
            }
            let Some(folder) = self.storage.get_folder(&fid)? else {
                break;
            };
            if folder.is_vault {
                return Ok(true);
            }
            current = folder.parent_id;
        }
        Ok(false)
    }

    fn current_vault_master_key(
        &self,
        locked_message: &str,
    ) -> Result<VaultMasterKey, LinuxCoreError> {
        self.vault_vmk
            .lock()
            .expect("vmk lock")
            .clone()
            .ok_or_else(|| LinuxCoreError::VaultLocked(locked_message.to_string()))
    }

    fn encrypt_inline_fields(
        &self,
        item_id: &str,
        title: &str,
        content_inline: Option<&str>,
        locked_message: &str,
    ) -> Result<(String, Option<String>, Value), LinuxCoreError> {
        let vmk_guard = self.vault_vmk.lock().expect("vmk lock");
        let vmk = vmk_guard
            .as_ref()
            .ok_or_else(|| LinuxCoreError::VaultLocked(locked_message.to_string()))?;
        let enc = encrypt_inline_item(vmk, DEFAULT_VAULT_KEY_ID, item_id, title, content_inline)?;
        let meta_val = serde_json::to_value(&enc.encryption_meta)?;
        Ok((
            ENCRYPTED_TITLE_PLACEHOLDER.to_string(),
            enc.content_inline,
            meta_val,
        ))
    }

    fn sync_links_for_item(&self, item: &Item) -> Result<(), LinuxCoreError> {
        if item.encryption_mode == EncryptionMode::E2eeV1 {
            self.storage.set_item_links(&item.id, &[])?;
            for bl in self.storage.get_backlinks(&item.id)? {
                let _ =
                    self.storage
                        .delete_item_link(&bl.source_item_id, &item.id, bl.link_type)?;
            }
            return Ok(());
        }
        let text = item.content_inline.as_deref().unwrap_or("");
        let extracted = extract_links_from_text(text);
        if extracted.is_empty() {
            self.storage.set_item_links(&item.id, &[])?;
            return Ok(());
        }
        let all_items = self.list_all_items(ItemFilter::default())?;
        let mut links = Vec::new();
        for ex in extracted {
            let target_norm = ex.target_id.trim();
            if let Some(target) = all_items.iter().find(|c| {
                c.id != item.id
                    && c.deleted_at.is_none()
                    && c.encryption_mode != EncryptionMode::E2eeV1
                    && (c.id == target_norm || c.title.eq_ignore_ascii_case(target_norm))
            }) {
                links.push(ItemLink {
                    source_item_id: item.id.clone(),
                    target_item_id: target.id.clone(),
                    link_type: ex.link_type,
                    context_snippet: Some(ex.context_snippet),
                });
            }
        }
        self.storage.set_item_links(&item.id, &links)?;
        Ok(())
    }

    fn update_vault_index_for_detail(
        &self,
        detail: &ItemDetail,
        title: String,
        content_inline: Option<String>,
    ) -> Result<(), LinuxCoreError> {
        if detail.item.encryption_mode != EncryptionMode::E2eeV1 {
            return Ok(());
        }
        let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
        if let Some(idx) = idx_guard.as_mut() {
            let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
            let tag_ids: Vec<String> = detail.tags.iter().map(|t| t.id.clone()).collect();
            idx.upsert_decrypted_item_with_tag_ids(
                &detail.item,
                &DecryptedItemData {
                    title,
                    content_inline,
                },
                &tag_names,
                &tag_ids,
            )?;
        }
        self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn enqueue_item_upsert(
        &self,
        detail: &ItemDetail,
        base_revision: Option<u64>,
        ts: i64,
    ) -> Result<(), LinuxCoreError> {
        let item = &detail.item;
        let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
        let data = json!({
            "id": item.id,
            "kind": item.kind,
            "title": item.title,
            "content_inline": item.content_inline,
            "blob_sha256": item.blob_sha256,
            "mime_type": item.mime_type,
            "metadata": item.metadata,
            "folder_id": item.folder_id,
            "encryption_mode": item.encryption_mode,
            "encryption_meta": item.encryption_meta,
            "ai_index_status": item.ai_index_status,
            "pinned": item.pinned,
            "tags": tag_names,
            "deleted_at": item.deleted_at
        });
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type: SyncEntityType::Item,
            entity_id: Some(item.id.clone()),
            op: SyncOp::Upsert,
            base_revision,
            permanent: None,
            data: Some(data),
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        Ok(())
    }

    fn decrypt_for_view(&self, item: &Item) -> Result<DecryptedFields, LinuxCoreError> {
        if item.encryption_mode != EncryptionMode::E2eeV1 {
            return Ok(DecryptedFields {
                title: None,
                content: None,
                locked: false,
            });
        }
        let vmk = {
            let guard = self.vault_vmk.lock().expect("vmk lock");
            guard.clone()
        };
        let Some(vmk) = vmk else {
            return Ok(DecryptedFields {
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content: Some(None),
                locked: true,
            });
        };
        let dec = self.storage.decrypt_e2ee_inline_item(&vmk, item, None)?;
        Ok(DecryptedFields {
            title: Some(dec.title),
            content: Some(dec.content_inline),
            locked: false,
        })
    }

    fn decrypt_for_view_snapshot(&self, item: &Item) -> Result<DecryptedFields, LinuxCoreError> {
        match self.decrypt_for_view(item) {
            Ok(dec) => Ok(dec),
            Err(LinuxCoreError::Storage(StorageError::Crypto(_))) => Ok(DecryptedFields {
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content: Some(None),
                locked: true,
            }),
            Err(err) => Err(err),
        }
    }

    fn to_item_view(&self, item: Item) -> Result<ItemView, LinuxCoreError> {
        let dec = self.decrypt_for_view_snapshot(&item)?;
        Ok(ItemView {
            id: item.id,
            folder_id: item.folder_id,
            kind: item.kind,
            mime_type: item.mime_type,
            title: dec.title.unwrap_or(item.title),
            content_inline: dec.content.unwrap_or(item.content_inline),
            blob_sha256: item.blob_sha256,
            byte_size: item.byte_size,
            encryption_mode: item.encryption_mode,
            decryption_locked: dec.locked,
            revision: item.revision,
            pinned: item.pinned,
            created_at: item.created_at,
            updated_at: item.updated_at,
            deleted_at: item.deleted_at,
        })
    }

    fn to_item_view_detail(&self, detail: ItemDetail) -> Result<ItemViewDetail, LinuxCoreError> {
        let dec = self.decrypt_for_view(&detail.item)?;
        let item = ItemView {
            id: detail.item.id,
            folder_id: detail.item.folder_id,
            kind: detail.item.kind,
            mime_type: detail.item.mime_type,
            title: dec.title.unwrap_or(detail.item.title),
            content_inline: dec.content.unwrap_or(detail.item.content_inline),
            blob_sha256: detail.item.blob_sha256,
            byte_size: detail.item.byte_size,
            encryption_mode: detail.item.encryption_mode,
            decryption_locked: dec.locked,
            revision: detail.item.revision,
            pinned: detail.item.pinned,
            created_at: detail.item.created_at,
            updated_at: detail.item.updated_at,
            deleted_at: detail.item.deleted_at,
        };
        Ok(ItemViewDetail {
            item,
            tags: detail.tags,
            backlinks: detail.backlinks,
            outgoing_links: detail.outgoing_links,
            decryption_locked: dec.locked,
        })
    }

    fn to_item_view_detail_snapshot(
        &self,
        detail: ItemDetail,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        let dec = self.decrypt_for_view_snapshot(&detail.item)?;
        let item = ItemView {
            id: detail.item.id,
            folder_id: detail.item.folder_id,
            kind: detail.item.kind,
            mime_type: detail.item.mime_type,
            title: dec.title.unwrap_or(detail.item.title),
            content_inline: dec.content.unwrap_or(detail.item.content_inline),
            blob_sha256: detail.item.blob_sha256,
            byte_size: detail.item.byte_size,
            encryption_mode: detail.item.encryption_mode,
            decryption_locked: dec.locked,
            revision: detail.item.revision,
            pinned: detail.item.pinned,
            created_at: detail.item.created_at,
            updated_at: detail.item.updated_at,
            deleted_at: detail.item.deleted_at,
        };
        Ok(ItemViewDetail {
            item,
            tags: detail.tags,
            backlinks: detail.backlinks,
            outgoing_links: detail.outgoing_links,
            decryption_locked: dec.locked,
        })
    }

    fn install_vault_index(
        &self,
        target_vmk: Option<VaultMasterKey>,
    ) -> Result<(), LinuxCoreError> {
        install_vault_index_parts(
            &self.storage,
            &self.vault_vmk,
            &self.vault_index,
            &self.vault_index_generation,
            target_vmk,
        )
    }

    fn refresh_vault_index_if_unlocked(&self) -> Result<(), LinuxCoreError> {
        self.install_vault_index(None)
    }

    fn build_sync_http_client(&self) -> Result<SyncHttpClient, LinuxCoreError> {
        let guard = self.sync_config.lock().expect("sync config lock");
        let cfg_in = guard
            .as_ref()
            .ok_or_else(|| LinuxCoreError::Auth("sync is not configured".to_string()))?;
        let mut cfg = SyncClientConfig::new(cfg_in.base_url.clone());
        cfg.bearer_token = cfg_in.bearer_token.clone();
        Ok(SyncHttpClient::new(cfg)?)
    }

    fn build_sync_engine(&self) -> Result<SyncEngine, LinuxCoreError> {
        let client = self.build_sync_http_client()?;
        let (blobs_dir, blob_max_bytes) = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            (guard.root_dir().to_path_buf(), guard.max_bytes())
        };
        let engine = SyncEngine::new(
            client,
            self.storage.clone(),
            SyncEngineConfig {
                blobs_dir: Some(blobs_dir),
                blob_max_bytes,
                ..SyncEngineConfig::default()
            },
        )?;
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        engine.set_vault_master_key(vmk);
        Ok(engine)
    }

    fn is_selected_draft_encrypted(&self, item_id: &str) -> Result<bool, LinuxCoreError> {
        if self.layout.draft.is_encrypted {
            return Ok(true);
        }
        if let Some(item) = self.storage.get_item(item_id)? {
            if item.encryption_mode == EncryptionMode::E2eeV1 {
                return Ok(true);
            }
            if self.is_vault_folder(item.folder_id.as_deref())? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn seal_dirty_draft_if_needed(&mut self) -> Result<bool, LinuxCoreError> {
        if !self.layout.draft.is_dirty() {
            return Ok(false);
        }
        let Some(selected_id) = self.layout.draft.selected_item_id.clone() else {
            return Ok(false);
        };
        let is_encrypted = self
            .is_selected_draft_encrypted(&selected_id)
            .unwrap_or(self.layout.draft.is_encrypted);
        if !is_encrypted {
            return Ok(false);
        }
        let Some(vmk) = self.vault_vmk.lock().expect("vmk lock").clone() else {
            return Ok(false);
        };

        let should_seal = if self.is_vault_rotation_in_progress() {
            true
        } else {
            match self.save_dirty_draft("owner") {
                Ok(SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_)) => false,
                Ok(SaveDraftOutcome::ConflictDetected { .. }) | Err(_) => true,
            }
        };
        if !should_seal {
            return Ok(false);
        }

        let encrypted = encrypt_inline_item(
            &vmk,
            DEFAULT_VAULT_KEY_ID,
            &selected_id,
            &self.layout.draft.title_draft,
            Some(&self.layout.draft.content_draft),
        )?;
        self.sealed_pending_draft = Some(SealedPendingDraft {
            item_id: selected_id,
            base_revision: self.layout.draft.base_revision,
            encrypted,
        });
        Ok(true)
    }

    fn restore_sealed_pending_draft(
        &mut self,
        vmk: &VaultMasterKey,
    ) -> Result<bool, LinuxCoreError> {
        let Some(sealed) = self.sealed_pending_draft.take() else {
            return Ok(false);
        };
        if self.layout.draft.selected_item_id.as_deref() != Some(sealed.item_id.as_str()) {
            self.sealed_pending_draft = Some(sealed);
            return Ok(false);
        }
        let decrypted = decrypt_inline_item(
            vmk,
            &sealed.item_id,
            sealed.encrypted.content_inline.as_deref(),
            &sealed.encrypted.encryption_meta,
        )?;
        let detail = self.get_item_snapshot(&sealed.item_id)?;
        let restored_content = decrypted.content_inline.unwrap_or_default();
        match detail {
            Some(ref d) => {
                self.layout.draft.apply_detail(Some(d));
                self.layout.draft.title_draft = decrypted.title;
                self.layout.draft.content_draft = restored_content;
                self.layout.draft.base_revision = sealed.base_revision.or(Some(d.item.revision));
                if self.layout.draft.base_revision != Some(d.item.revision) {
                    self.layout.draft.conflict = Some(DraftConflict {
                        item_id: d.item.id.clone(),
                        base_revision: self.layout.draft.base_revision,
                        incoming_revision: d.item.revision,
                        incoming_title: d.item.title.clone(),
                        incoming_content: d.item.content_inline.clone(),
                    });
                }
            }
            None => {
                self.layout.draft.selected_item_id = Some(sealed.item_id);
                self.layout.draft.clean_title.clear();
                self.layout.draft.clean_content.clear();
                self.layout.draft.title_draft = decrypted.title;
                self.layout.draft.content_draft = restored_content;
                self.layout.draft.base_revision = sealed.base_revision;
                self.layout.draft.locked = false;
                self.layout.draft.is_encrypted = true;
                self.layout.draft.conflict = None;
            }
        }
        Ok(true)
    }

    fn resolve_local_blob_bytes(
        &self,
        item: &Item,
        sha256: &str,
        vmk: Option<&VaultMasterKey>,
    ) -> Result<Option<Vec<u8>>, LinuxCoreError> {
        let raw_opt = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            guard.get(&self.storage, sha256, now_ms())?
        };
        let Some(raw_bytes) = raw_opt else {
            return Ok(None);
        };
        if item.encryption_mode == EncryptionMode::E2eeV1 {
            let blob_encrypted = self
                .storage
                .get_blob_meta(sha256)?
                .is_none_or(|m| m.is_encrypted);
            if blob_encrypted {
                let master_key = vmk.ok_or_else(|| {
                    LinuxCoreError::VaultLocked(
                        "vault must be unlocked before exporting an E2EE blob".to_string(),
                    )
                })?;
                let meta_val = item.encryption_meta.as_ref().ok_or_else(|| {
                    LinuxCoreError::InvalidInput("missing encryption_meta".to_string())
                })?;
                let meta: EncryptionMeta = serde_json::from_value(meta_val.clone())?;
                let (dek, blob_aad_id) = if let Some(src) =
                    meta.source_item_id.as_deref().filter(|src| *src != item.id)
                {
                    self.storage.authorize_e2ee_source_item(item, src, None)?;
                    (
                        unwrap_conflict_copy_dek(master_key, &item.id, src, &meta)?,
                        src,
                    )
                } else {
                    (
                        unwrap_dek(master_key, &meta.wrapped_dek, &item.id)?,
                        item.id.as_str(),
                    )
                };
                return Ok(Some(decrypt_item_blob(&dek, blob_aad_id, &raw_bytes)?));
            }
        }
        Ok(Some(raw_bytes))
    }

    fn resolve_text_body(
        &self,
        item: &Item,
        inline_body: Option<String>,
        vmk: Option<&VaultMasterKey>,
    ) -> Result<Option<String>, LinuxCoreError> {
        if let Some(text) = inline_body {
            return Ok(Some(text));
        }
        if let Some(sha) = item.blob_sha256.as_deref()
            && is_text_item_kind(item.kind)
            && let Some(bytes) = self.resolve_local_blob_bytes(item, sha, vmk)?
        {
            return Ok(String::from_utf8(bytes).ok());
        }
        Ok(None)
    }

    pub fn export_item(
        &self,
        item_id: &str,
        format: ExportFormat,
    ) -> Result<ExportedItem, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let detail = self
            .storage
            .get_item_detail(item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        if detail.item.deleted_at.is_some() {
            return Err(LinuxCoreError::NotFound(format!(
                "item not found: {item_id}"
            )));
        }
        let in_vault = self.is_vault_folder(detail.item.folder_id.as_deref())?;
        let is_e2ee = detail.item.encryption_mode == EncryptionMode::E2eeV1;
        let vmk = {
            let guard = self.vault_vmk.lock().expect("vmk lock");
            guard.clone()
        };
        if (is_e2ee || in_vault) && vmk.is_none() {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before exporting an E2EE or vault item".to_string(),
            ));
        }
        let (title, inline_body) = if is_e2ee {
            let master_key = vmk.as_ref().expect("vmk verified");
            let dec = self
                .storage
                .decrypt_e2ee_inline_item(master_key, &detail.item, None)?;
            (dec.title, dec.content_inline)
        } else {
            (
                detail.item.title.clone(),
                detail.item.content_inline.clone(),
            )
        };
        let tags: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
        let effective_mime = if detail.item.mime_type.trim().is_empty() {
            detail.item.kind.default_mime_type().to_string()
        } else {
            detail.item.mime_type.clone()
        };

        let can_use_inline_body = is_text_item_kind(detail.item.kind)
            || (detail.item.blob_sha256.is_none()
                && is_text_preview_eligible(detail.item.kind, &effective_mime));

        match format {
            ExportFormat::Markdown => {
                let resolved_body = if can_use_inline_body {
                    self.resolve_text_body(&detail.item, inline_body, vmk.as_ref())?
                } else {
                    None
                };
                let rendered =
                    render_markdown_export(&detail.item, &title, resolved_body.as_deref(), &tags);
                let filename = sanitize_export_filename(&title, &detail.item.id, "md");
                Ok(ExportedItem {
                    filename,
                    mime_type: "text/markdown".to_string(),
                    bytes: rendered.clone().into_bytes(),
                    text_preview: Some(rendered),
                })
            }
            ExportFormat::Raw => {
                let ext = extension_for_item(detail.item.kind, &effective_mime);
                let filename = sanitize_export_filename(&title, &detail.item.id, ext);
                let (bytes, text_preview) = if let Some(text) =
                    inline_body.filter(|_| can_use_inline_body)
                {
                    (text.clone().into_bytes(), Some(text))
                } else if let Some(sha) = detail.item.blob_sha256.as_deref() {
                    let blob_bytes = self
                        .resolve_local_blob_bytes(&detail.item, sha, vmk.as_ref())?
                        .ok_or_else(|| {
                            LinuxCoreError::NotFound(format!(
                                "blob not found in local cache: {sha}"
                            ))
                        })?;
                    let preview = if is_text_preview_eligible(detail.item.kind, &effective_mime) {
                        String::from_utf8(blob_bytes.clone()).ok()
                    } else {
                        None
                    };
                    (blob_bytes, preview)
                } else {
                    let preview = if is_text_preview_eligible(detail.item.kind, &effective_mime) {
                        Some(String::new())
                    } else {
                        None
                    };
                    (Vec::new(), preview)
                };
                Ok(ExportedItem {
                    filename,
                    mime_type: effective_mime,
                    bytes,
                    text_preview,
                })
            }
            ExportFormat::Json => {
                let resolved_body =
                    self.resolve_text_body(&detail.item, inline_body, vmk.as_ref())?;
                let payload =
                    build_export_json_value(&detail.item, &title, resolved_body.as_deref(), &tags);
                let json_text = serde_json::to_string_pretty(&payload)?;
                let filename = sanitize_export_filename(&title, &detail.item.id, "json");
                Ok(ExportedItem {
                    filename,
                    mime_type: "application/json".to_string(),
                    bytes: json_text.clone().into_bytes(),
                    text_preview: Some(json_text),
                })
            }
        }
    }

    pub fn open_export_sheet(&mut self) -> Result<(), LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let item_id = self.layout.draft.selected_item_id.clone().ok_or_else(|| {
            LinuxCoreError::InvalidInput("select an item before exporting".to_string())
        })?;
        if self.layout.draft.is_dirty() {
            match self.save_dirty_draft("owner")? {
                SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
                SaveDraftOutcome::ConflictDetected { conflict } => {
                    return Err(LinuxCoreError::Conflict(format!(
                        "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                        conflict.item_id, conflict.base_revision, conflict.incoming_revision
                    )));
                }
            }
        }
        let item = self
            .storage
            .get_item(&item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        if item.deleted_at.is_some() {
            return Err(LinuxCoreError::NotFound(format!(
                "item not found: {item_id}"
            )));
        }
        let in_vault = self.is_vault_folder(item.folder_id.as_deref())?;
        if (item.encryption_mode == EncryptionMode::E2eeV1 || in_vault) && !self.is_vault_unlocked()
        {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before exporting an E2EE or vault item".to_string(),
            ));
        }
        self.layout.open_export_sheet();
        Ok(())
    }

    pub fn close_export_sheet(&mut self) {
        self.layout.close_export_sheet();
    }

    pub fn open_share_sheet(&mut self) -> Result<(), LinuxCoreError> {
        let item_id = self.layout.draft.selected_item_id.clone().ok_or_else(|| {
            LinuxCoreError::InvalidInput("select an item before sharing".to_string())
        })?;
        if self.layout.draft.is_dirty() {
            match self.save_dirty_draft("owner")? {
                SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
                SaveDraftOutcome::ConflictDetected { conflict } => {
                    return Err(LinuxCoreError::Conflict(format!(
                        "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                        conflict.item_id, conflict.base_revision, conflict.incoming_revision
                    )));
                }
            }
        }
        if let Some(active_ep) = self.share_state.active_endpoint()
            && let Ok(normalized_active) = EndpointValidator::normalize(active_ep)
            && self.resolve_share_endpoint().ok().as_deref() != Some(normalized_active.as_str())
        {
            self.share_state.reset_for_item_change();
        }
        self.share_state
            .prepare_active_item_context(&item_id, false);
        if let Some(item) = self.storage.get_item(&item_id)?
            && (item.encryption_mode == EncryptionMode::E2eeV1
                || self.is_vault_folder(item.folder_id.as_deref())?)
        {
            self.share_state.block_vault_item(&item_id);
        }
        self.layout.open_share_sheet();
        Ok(())
    }

    pub fn close_share_sheet(&mut self) {
        self.layout.close_share_sheet();
    }

    pub fn is_active_item_findable(&self) -> Result<bool, LinuxCoreError> {
        if self.app_locked || self.layout.draft.locked {
            return Ok(false);
        }
        let Some(item_id) = self.layout.draft.selected_item_id.as_deref() else {
            return Ok(false);
        };
        let Some(detail) = self.get_item_snapshot(item_id)? else {
            return Ok(false);
        };
        Ok(!detail.decryption_locked && supports_in_editor_find(&detail.item))
    }

    pub fn is_active_item_replaceable(&self) -> Result<bool, LinuxCoreError> {
        if self.app_locked || self.layout.draft.locked {
            return Ok(false);
        }
        let Some(item_id) = self.layout.draft.selected_item_id.as_deref() else {
            return Ok(false);
        };
        let Some(detail) = self.get_item_snapshot(item_id)? else {
            return Ok(false);
        };
        Ok(!detail.decryption_locked
            && detail.item.deleted_at.is_none()
            && supports_in_editor_find(&detail.item))
    }

    pub fn is_active_item_markdown_editable(&self) -> Result<bool, LinuxCoreError> {
        if self.app_locked || self.layout.draft.locked {
            return Ok(false);
        }
        let Some(item_id) = self.layout.draft.selected_item_id.as_deref() else {
            return Ok(false);
        };
        let Some(detail) = self.get_item_snapshot(item_id)? else {
            return Ok(false);
        };
        Ok(!detail.decryption_locked
            && detail.item.deleted_at.is_none()
            && detail.item.kind == ItemKind::Markdown)
    }

    fn is_item_navigable(&self, item_id: &str) -> Result<bool, LinuxCoreError> {
        Ok(self
            .get_item_snapshot(item_id)?
            .is_some_and(|d| d.item.deleted_at.is_none()))
    }

    fn prune_invalid_open_tabs(&mut self) -> Result<(), LinuxCoreError> {
        let tabs = self.layout.open_tabs().to_vec();
        for id in tabs {
            if !self.is_item_navigable(&id)? {
                self.layout.remove_item_from_navigation(&id);
            }
        }
        Ok(())
    }

    pub fn navigate_back(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let current_id = self
            .layout
            .draft
            .selected_item_id
            .as_deref()
            .filter(|id| self.is_item_navigable(id).unwrap_or(false))
            .map(str::to_string);
        let candidates = self.layout.nav_back_candidates().to_vec();
        let mut chosen: Option<(usize, String)> = None;
        for (idx, id) in candidates.iter().enumerate().rev() {
            if current_id.as_deref() != Some(id.as_str()) && self.is_item_navigable(id)? {
                chosen = Some((idx, id.clone()));
                break;
            }
        }
        let Some((idx, target_id)) = chosen else {
            self.layout.clear_nav_back();
            return Ok(false);
        };
        self.select_item_internal(Some(&target_id), "owner", false)?;
        self.layout.commit_nav_back_to(idx, current_id.as_deref());
        Ok(true)
    }

    pub fn navigate_forward(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let current_id = self
            .layout
            .draft
            .selected_item_id
            .as_deref()
            .filter(|id| self.is_item_navigable(id).unwrap_or(false))
            .map(str::to_string);
        let candidates = self.layout.nav_forward_candidates().to_vec();
        let mut chosen: Option<(usize, String)> = None;
        for (idx, id) in candidates.iter().enumerate().rev() {
            if current_id.as_deref() != Some(id.as_str()) && self.is_item_navigable(id)? {
                chosen = Some((idx, id.clone()));
                break;
            }
        }
        let Some((idx, target_id)) = chosen else {
            self.layout.clear_nav_forward();
            return Ok(false);
        };
        self.select_item_internal(Some(&target_id), "owner", false)?;
        self.layout
            .commit_nav_forward_to(idx, current_id.as_deref());
        Ok(true)
    }

    pub fn next_tab(&mut self) -> Result<bool, LinuxCoreError> {
        self.cycle_tab(1)
    }

    pub fn prev_tab(&mut self) -> Result<bool, LinuxCoreError> {
        self.cycle_tab(-1)
    }

    fn cycle_tab(&mut self, delta: isize) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.prune_invalid_open_tabs()?;
        let tabs = self.layout.open_tabs().to_vec();
        if tabs.is_empty() {
            return Ok(false);
        }
        let current = self.layout.draft.selected_item_id.as_deref();
        if tabs.len() == 1 {
            if current == Some(tabs[0].as_str()) {
                return Ok(false);
            }
            self.select_item_with_actor(Some(&tabs[0]), "owner")?;
            return Ok(true);
        }
        let target_idx = match current.and_then(|id| tabs.iter().position(|t| t == id)) {
            Some(pos) => ((pos as isize + delta).rem_euclid(tabs.len() as isize)) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    tabs.len() - 1
                }
            }
        };
        let target_id = tabs[target_idx].clone();
        self.select_item_with_actor(Some(&target_id), "owner")?;
        Ok(true)
    }

    pub fn close_active_tab(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let target = self
            .layout
            .draft
            .selected_item_id
            .clone()
            .or_else(|| self.layout.open_tabs().last().cloned());
        let Some(id) = target else {
            return Ok(false);
        };
        self.close_tab(&id)
    }

    pub fn close_tab(&mut self, item_id: &str) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let is_active = self.layout.draft.selected_item_id.as_deref() == Some(item_id);
        let has_tab = self.layout.open_tabs().iter().any(|id| id == item_id);
        if !has_tab && !is_active {
            return Ok(false);
        }
        if is_active {
            let next_id = self.layout.next_tab_after_close(item_id);
            self.select_item_internal(next_id.as_deref(), "owner", false)?;
        }
        self.layout.remove_tab(item_id);
        Ok(true)
    }

    fn sync_find_replace_with_active_item(&mut self, item_changed: bool) {
        if !self.is_active_item_findable().unwrap_or(false) {
            self.layout.find_replace.clear(true, false);
        } else if item_changed
            || self.layout.find_replace.visible
            || !self.layout.find_replace.query.is_empty()
        {
            self.layout.refresh_editor_find_matches(false);
        }
    }

    fn is_item_vault_locked(&self, item_id: &str) -> Result<bool, LinuxCoreError> {
        if self.is_vault_unlocked() {
            return Ok(false);
        }
        let Some(item) = self.storage.get_item(item_id)? else {
            return Ok(false);
        };
        Ok(item.encryption_mode == EncryptionMode::E2eeV1
            || self.is_vault_folder(item.folder_id.as_deref())?)
    }

    fn ensure_split_panes_vault_unlocked(&self) -> Result<(), LinuxCoreError> {
        if self.layout.draft.locked {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before using split panes with an encrypted item"
                    .to_string(),
            ));
        }
        if let Some(active_id) = self.layout.draft.selected_item_id.as_deref()
            && self.is_item_vault_locked(active_id)?
        {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before using split panes with an encrypted item"
                    .to_string(),
            ));
        }
        if let Some(other_id) = self.layout.inactive_split_item_id()
            && self.is_item_vault_locked(other_id)?
        {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before switching or managing a split pane with an encrypted item"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn commit_dirty_draft_for_command(&mut self, actor: &str) -> Result<(), LinuxCoreError> {
        if let Some(conflict) = self.layout.draft.conflict.clone() {
            return Err(LinuxCoreError::Conflict(format!(
                "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                conflict.item_id, conflict.base_revision, conflict.incoming_revision
            )));
        }
        match self.save_dirty_draft(actor)? {
            SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => Ok(()),
            SaveDraftOutcome::ConflictDetected { conflict } => {
                Err(LinuxCoreError::Conflict(format!(
                    "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                    conflict.item_id, conflict.base_revision, conflict.incoming_revision
                )))
            }
        }
    }

    fn reconcile_split_panes(&mut self) -> Result<(), LinuxCoreError> {
        self.layout.sync_active_split_item();
        if self.layout.split_orientation == SplitOrientation::None {
            return Ok(());
        }
        let active_id = self.layout.draft.selected_item_id.clone();
        let inactive_id = self.layout.inactive_split_item_id().map(str::to_string);

        let active_invalid = match active_id.as_deref() {
            Some(id) => !self.is_item_navigable(id)? || self.is_item_vault_locked(id)?,
            None => false,
        };
        let inactive_invalid = match inactive_id.as_deref() {
            Some(id) => !self.is_item_navigable(id)? || self.is_item_vault_locked(id)?,
            None => false,
        };

        if active_invalid || inactive_invalid {
            self.layout.close_other_split_panes();
        }
        Ok(())
    }

    pub fn toggle_pin_selected_item(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        let Some(item_id) = self.layout.draft.selected_item_id.clone() else {
            return Ok(false);
        };
        let Some(snapshot) = self.get_item_snapshot(&item_id)? else {
            return Ok(false);
        };
        if snapshot.item.deleted_at.is_some() {
            return Ok(false);
        }
        if self.layout.draft.locked
            || snapshot.decryption_locked
            || self.is_item_vault_locked(&item_id)?
        {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before pinning or unpinning an E2EE or vault item"
                    .to_string(),
            ));
        }
        self.commit_dirty_draft_for_command("owner")?;
        let Some(latest) = self.get_item_snapshot(&item_id)? else {
            return Ok(false);
        };
        if latest.item.deleted_at.is_some() {
            return Ok(false);
        }
        if latest.decryption_locked || self.is_item_vault_locked(&item_id)? {
            return Err(LinuxCoreError::VaultLocked(
                "vault must be unlocked before pinning or unpinning an E2EE or vault item"
                    .to_string(),
            ));
        }
        self.layout.draft.reconcile(Some(&latest));
        let base_revision = self
            .layout
            .draft
            .base_revision
            .unwrap_or(latest.item.revision);
        let updated = self.patch_item(
            &item_id,
            LinuxItemPatch {
                base_revision,
                pinned: Some(!latest.item.pinned),
                ..Default::default()
            },
            "owner",
        )?;
        self.layout.draft.apply_detail(Some(&updated));
        self.layout.sync_active_split_item();
        Ok(true)
    }

    pub fn split_window(&mut self, orientation: SplitOrientation) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        self.ensure_split_panes_vault_unlocked()?;
        self.commit_dirty_draft_for_command("owner")?;
        self.reconcile_split_panes()?;
        self.layout.open_split(orientation);
        Ok(true)
    }

    pub fn delete_other_windows(&mut self) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        self.ensure_split_panes_vault_unlocked()?;
        self.commit_dirty_draft_for_command("owner")?;
        self.reconcile_split_panes()?;
        Ok(self.layout.close_other_split_panes())
    }

    pub fn focus_other_window(&mut self, count: u32) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        self.ensure_split_panes_vault_unlocked()?;
        self.commit_dirty_draft_for_command("owner")?;
        self.reconcile_split_panes()?;
        if self.layout.split_orientation == SplitOrientation::None {
            return Ok(false);
        }
        let steps = (count.max(1) as usize) % 2;
        if steps == 0 {
            return Ok(true);
        }
        let prev_pane = self.layout.active_split_pane;
        let next_pane = 1 - prev_pane;
        let target_id = if next_pane == 0 {
            self.layout.primary_item_id.clone()
        } else {
            self.layout.secondary_item_id.clone()
        };
        self.layout.active_split_pane = next_pane;
        if let Err(err) = self.select_item_internal(target_id.as_deref(), "owner", false) {
            self.layout.active_split_pane = prev_pane;
            self.layout.sync_active_split_item();
            return Err(err);
        }
        self.layout.sync_active_split_item();
        Ok(true)
    }

    pub fn dispatch_command(&mut self, command: CommandId) -> Result<bool, LinuxCoreError> {
        let inv = CommandInvocation::simple(command);
        self.dispatch_command_invocation(&inv)
    }

    pub fn dispatch_command_invocation(
        &mut self,
        invocation: &CommandInvocation,
    ) -> Result<bool, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let handled = match invocation.command {
            CommandId::NavCommandPalette
            | CommandId::NavQuickOpen
            | CommandId::EmacsFindFile
            | CommandId::EmacsExecuteExtendedCommand => {
                self.layout.open_command_palette();
                return Ok(true);
            }
            CommandId::NavSearch => {
                self.layout.close_transient_overlays();
                self.layout.ensure_list_visible();
                self.layout.is_search_focused = true;
                true
            }
            CommandId::NavFocusSidebar => {
                self.layout.focus_pane(FocusPane::Sidebar);
                true
            }
            CommandId::NavFocusList => {
                self.layout.focus_pane(FocusPane::List);
                true
            }
            CommandId::NavFocusEditor => {
                self.layout.focus_pane(FocusPane::Editor);
                true
            }
            CommandId::NavFocusInspector => {
                self.layout.focus_pane(FocusPane::Inspector);
                self.refresh_selected_revisions()?;
                true
            }
            CommandId::NavBack => self.navigate_back()?,
            CommandId::NavForward => self.navigate_forward()?,
            CommandId::NavNextTab | CommandId::EmacsSwitchBuffer => self.next_tab()?,
            CommandId::NavPrevTab => self.prev_tab()?,
            CommandId::NavCloseTab | CommandId::EmacsKillBuffer => self.close_active_tab()?,
            CommandId::NavToggleSidebar => {
                self.layout.toggle_sidebar();
                true
            }
            CommandId::NavToggleInspector => {
                self.layout.toggle_inspector();
                true
            }
            CommandId::ItemRevisions => {
                self.layout.is_inspector_open = true;
                self.refresh_selected_revisions()?;
                true
            }
            CommandId::EditorTogglePreview | CommandId::EmacsTogglePreview => {
                self.layout.toggle_editor_preview();
                true
            }
            CommandId::EditorToggleSplit => {
                self.layout.toggle_editor_split();
                true
            }
            CommandId::EditorToggleBold => {
                if self.is_active_item_markdown_editable()? {
                    let transform = toggle_markdown_bold(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorToggleItalic => {
                if self.is_active_item_markdown_editable()? {
                    let transform = toggle_markdown_italic(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorToggleCode => {
                if self.is_active_item_markdown_editable()? {
                    let transform = toggle_markdown_code(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorInsertLink => {
                if self.is_active_item_markdown_editable()? {
                    let args_obj = invocation.args.as_ref().and_then(|v| v.as_object());
                    let link_text = args_obj
                        .and_then(|m| m.get("text"))
                        .and_then(|v| v.as_str());
                    let link_url = args_obj.and_then(|m| m.get("url")).and_then(|v| v.as_str());
                    let transform = insert_markdown_link(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                        link_text,
                        link_url,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorIndent => {
                if self.is_active_item_replaceable()? {
                    let spaces = invocation
                        .args
                        .as_ref()
                        .and_then(|v| v.as_object())
                        .and_then(|m| m.get("spaces"))
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .unwrap_or(2);
                    let count = invocation.count.max(1) as usize;
                    let transform = indent_text_lines(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                        spaces,
                        count,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorOutdent => {
                if self.is_active_item_replaceable()? {
                    let spaces = invocation
                        .args
                        .as_ref()
                        .and_then(|v| v.as_object())
                        .and_then(|m| m.get("spaces"))
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .unwrap_or(2);
                    let count = invocation.count.max(1) as usize;
                    let transform = outdent_text_lines(
                        &self.layout.draft.content_draft,
                        self.layout.editor_cursor_offset,
                        self.layout.editor_selection_len,
                        spaces,
                        count,
                    );
                    self.layout.apply_text_transform(transform);
                    true
                } else {
                    false
                }
            }
            CommandId::EditorFind => {
                self.layout.find_replace.initial_direction = VimSearchDirection::Forward;
                if self.is_active_item_findable()? {
                    self.layout.open_editor_find(false);
                } else {
                    self.layout.close_editor_find();
                    self.layout.is_search_focused = true;
                }
                true
            }
            CommandId::EditorFindNext => {
                if self.is_active_item_findable()? {
                    if self.layout.find_replace.query.is_empty() {
                        self.layout.find_replace.initial_direction = VimSearchDirection::Forward;
                        self.layout.open_editor_find(false);
                    } else {
                        self.layout.find_next_editor_match();
                    }
                    true
                } else {
                    false
                }
            }
            CommandId::EditorFindPrev => {
                if self.is_active_item_findable()? {
                    if self.layout.find_replace.query.is_empty() {
                        self.layout.find_replace.initial_direction = VimSearchDirection::Forward;
                        self.layout.open_editor_find(false);
                    } else {
                        self.layout.find_prev_editor_match();
                    }
                    true
                } else {
                    false
                }
            }
            CommandId::VimSearchForward | CommandId::VimSearchBackward => {
                let direction = if invocation.command == CommandId::VimSearchForward {
                    VimSearchDirection::Forward
                } else {
                    VimSearchDirection::Backward
                };
                self.layout.find_replace.vim_search_direction = direction;
                self.layout.find_replace.initial_direction = direction;
                if self.is_active_item_findable()? {
                    self.layout.open_editor_find(false);
                } else {
                    self.layout.close_editor_find();
                    self.layout.is_search_focused = true;
                }
                true
            }
            CommandId::VimSearchNext | CommandId::VimSearchPrev => {
                if self.is_active_item_findable()? {
                    if self.layout.find_replace.query.is_empty() {
                        self.layout.find_replace.initial_direction =
                            if invocation.command == CommandId::VimSearchNext {
                                self.layout.find_replace.vim_search_direction
                            } else {
                                self.layout.find_replace.vim_search_direction.inverted()
                            };
                        self.layout.open_editor_find(false);
                    } else {
                        let base = self.layout.find_replace.vim_search_direction;
                        let direction = if invocation.command == CommandId::VimSearchNext {
                            base
                        } else {
                            base.inverted()
                        };
                        self.layout
                            .find_editor_match_steps(direction, invocation.count);
                    }
                    true
                } else {
                    false
                }
            }
            CommandId::EmacsIsearchForward | CommandId::EmacsIsearchBackward => {
                self.layout.find_replace.initial_direction = VimSearchDirection::Forward;
                if self.is_active_item_findable()? {
                    if !self.layout.find_replace.visible
                        || self.layout.find_replace.query.is_empty()
                    {
                        self.layout.open_editor_find(false);
                    } else if invocation.command == CommandId::EmacsIsearchForward {
                        self.layout.find_next_editor_match();
                    } else {
                        self.layout.find_prev_editor_match();
                    }
                } else {
                    self.layout.close_editor_find();
                    self.layout.is_search_focused = true;
                }
                true
            }
            CommandId::EditorReplace => {
                if self.is_active_item_replaceable()? {
                    if !self.layout.find_replace.visible {
                        self.layout.open_editor_find(true);
                    } else {
                        self.layout.find_replace.replace_visible = true;
                        if !self.layout.find_replace.query.is_empty() {
                            self.layout.replace_current_editor_match();
                        }
                    }
                    true
                } else {
                    false
                }
            }
            CommandId::ItemSave | CommandId::EmacsSaveBuffer => {
                match self.save_dirty_draft("owner")? {
                    SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_) => {}
                    SaveDraftOutcome::ConflictDetected { conflict } => {
                        return Err(LinuxCoreError::Conflict(format!(
                            "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                            conflict.item_id, conflict.base_revision, conflict.incoming_revision
                        )));
                    }
                }
                true
            }
            CommandId::ItemPinToggle => self.toggle_pin_selected_item()?,
            CommandId::EmacsSplitWindowBelow => self.split_window(SplitOrientation::Vertical)?,
            CommandId::EmacsSplitWindowRight => self.split_window(SplitOrientation::Horizontal)?,
            CommandId::EmacsDeleteOtherWindows => self.delete_other_windows()?,
            CommandId::EmacsOtherWindow => self.focus_other_window(invocation.count)?,
            CommandId::ItemShare => {
                self.open_share_sheet()?;
                return Ok(true);
            }
            CommandId::ItemExport => {
                self.open_export_sheet()?;
                return Ok(true);
            }
            CommandId::AppLockVault => {
                self.lock_vault()?;
                true
            }
            _ => false,
        };
        if handled {
            self.layout.close_command_palette();
        }
        Ok(handled)
    }

    pub fn begin_load_shares(&mut self, item_id: &str) -> Result<ShareLoadTicket, LinuxCoreError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput(
                "Select an item before loading share links.".to_string(),
            );
            self.share_state.error_message = Some(err.to_string());
            return Err(err);
        }
        if let Err(err) = self.ensure_item_shareable(trimmed) {
            self.share_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let (endpoint, token) = match self.resolve_share_credentials() {
            Ok(creds) => creds,
            Err(err) => {
                self.share_state.prepare_active_item_context(trimmed, false);
                self.share_state.active_shares.clear();
                self.share_state.all_shares.clear();
                self.share_state.is_loading = false;
                self.share_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        Ok(self.share_state.begin_load(trimmed, endpoint, token))
    }

    pub fn finish_load_shares(
        &mut self,
        ticket: ShareLoadTicket,
        result: Result<Vec<PublicShareRecord>, LinuxCoreError>,
    ) -> bool {
        if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.share_state.invalidate_stale_load(&ticket);
            return false;
        }
        self.share_state.finish_load(ticket, result)
    }

    pub fn load_shares_for_item(
        &mut self,
        item_id: &str,
    ) -> Result<Vec<PublicShareRecord>, LinuxCoreError> {
        let ticket = self.begin_load_shares(item_id)?;
        let client = ShareHttpClient::new();
        let res = self.runtime.block_on(client.execute_load(&ticket));
        match res {
            Ok(shares) => {
                self.finish_load_shares(ticket, Ok(shares));
                Ok(self.share_state.active_shares.clone())
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_load_shares(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn begin_create_share(
        &mut self,
        item_id: &str,
        request: CreatePublicShareRequest,
    ) -> Result<ShareCreateTicket, LinuxCoreError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput(
                "Select an item before creating a share link.".to_string(),
            );
            self.share_state.error_message = Some(err.to_string());
            return Err(err);
        }
        self.ensure_item_shareable(trimmed)?;
        let mut normalized_req = match request.normalized() {
            Ok(req) => req,
            Err(err) => {
                self.share_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        if normalized_req.item_id != trimmed {
            normalized_req.item_id = trimmed.to_string();
        }
        if self.layout.draft.selected_item_id.as_deref() == Some(trimmed)
            && self.layout.draft.is_dirty()
        {
            match self.save_dirty_draft("owner") {
                Ok(SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_)) => {}
                Ok(SaveDraftOutcome::ConflictDetected { conflict }) => {
                    let err = LinuxCoreError::Conflict(format!(
                        "unsaved draft has a revision conflict on item {} (base {:?}, incoming {})",
                        conflict.item_id, conflict.base_revision, conflict.incoming_revision
                    ));
                    self.share_state.error_message = Some(err.to_string());
                    return Err(err);
                }
                Err(err) => {
                    self.share_state.error_message = Some(err.to_string());
                    return Err(err);
                }
            }
            self.ensure_item_shareable(trimmed)?;
        }
        let (endpoint, token) = match self.resolve_share_credentials() {
            Ok(creds) => creds,
            Err(err) => {
                self.share_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        let (blobs_dir, blob_max_bytes) = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            (guard.root_dir().to_path_buf(), guard.max_bytes())
        };
        Ok(self.share_state.begin_create(
            trimmed,
            normalized_req,
            endpoint,
            token,
            Some(ShareSyncContext {
                storage: self.storage.clone(),
                blobs_dir: Some(blobs_dir),
                blob_max_bytes,
                sync_lock: Arc::clone(&self.sync_lock),
                vault_vmk: self.vault_vmk.clone(),
            }),
        ))
    }

    pub fn finish_create_share(
        &mut self,
        ticket: ShareCreateTicket,
        result: Result<PublicShareRecord, LinuxCoreError>,
    ) -> Option<PublicShareRecord> {
        let created = if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.share_state.invalidate_stale_create(&ticket);
            None
        } else {
            self.share_state.finish_create(ticket, result)
        };
        let _ = self.reload_filtered_items();
        if let Some(selected_id) = self.layout.draft.selected_item_id.clone()
            && let Ok(latest) = self.get_item_snapshot(&selected_id)
        {
            self.layout.draft.reconcile(latest.as_ref());
        }
        created
    }

    pub fn create_share_for_item(
        &mut self,
        item_id: &str,
        request: CreatePublicShareRequest,
    ) -> Result<PublicShareRecord, LinuxCoreError> {
        let ticket = self.begin_create_share(item_id, request)?;
        let client = ShareHttpClient::new();
        let res = self.runtime.block_on(client.execute_create(&ticket));
        match res {
            Ok(created) => {
                self.finish_create_share(ticket, Ok(created.clone()));
                Ok(created)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_create_share(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn create_share_from_inputs(
        &mut self,
        item_id: &str,
    ) -> Result<PublicShareRecord, LinuxCoreError> {
        let request = self.share_state.build_request_from_inputs(item_id);
        self.create_share_for_item(item_id, request)
    }

    pub fn begin_revoke_share(&mut self, slug: &str) -> Result<ShareRevokeTicket, LinuxCoreError> {
        let trimmed = slug.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput("Share slug must not be empty.".to_string());
            self.share_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let (endpoint, token) = match self.resolve_share_credentials() {
            Ok(creds) => creds,
            Err(err) => {
                self.share_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        if let Some(active_ep) = self.share_state.active_endpoint() {
            let normalized_active = EndpointValidator::normalize(active_ep)?;
            if normalized_active != endpoint {
                let err = LinuxCoreError::Conflict(
                    "Cached shares belong to a different server endpoint; reload shares before revoking."
                        .to_string(),
                );
                self.share_state.error_message = Some(err.to_string());
                return Err(err);
            }
        }
        Ok(self.share_state.begin_revoke(trimmed, endpoint, token))
    }

    pub fn finish_revoke_share(
        &mut self,
        ticket: ShareRevokeTicket,
        result: Result<RevokePublicShareResponse, LinuxCoreError>,
    ) -> bool {
        if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.share_state.invalidate_stale_revoke(&ticket);
            return false;
        }
        self.share_state.finish_revoke(ticket, result)
    }

    pub fn revoke_share(
        &mut self,
        slug: &str,
    ) -> Result<RevokePublicShareResponse, LinuxCoreError> {
        let ticket = self.begin_revoke_share(slug)?;
        let client = ShareHttpClient::new();
        let res = self.runtime.block_on(client.execute_revoke(&ticket));
        match res {
            Ok(revoked) => {
                self.finish_revoke_share(ticket, Ok(revoked.clone()));
                Ok(revoked)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_revoke_share(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn resolve_share_url_for_record(
        &self,
        share: &PublicShareRecord,
    ) -> Result<String, LinuxCoreError> {
        let endpoint = if self.share_state.active_item_id.as_deref() == Some(share.item_id.as_str())
            && self
                .share_state
                .active_shares
                .iter()
                .any(|s| s.slug == share.slug)
            && let Some(ep) = self.share_state.active_endpoint()
        {
            EndpointValidator::normalize(ep)?
        } else {
            self.resolve_share_endpoint()?
        };
        resolve_share_url(&endpoint, &share.share_url, &share.slug)
    }

    pub fn copy_share_link(&mut self, share: &PublicShareRecord) -> Result<String, LinuxCoreError> {
        let url = self.resolve_share_url_for_record(share)?;
        self.share_state.record_copied(&url);
        Ok(url)
    }

    fn ensure_item_shareable(&mut self, item_id: &str) -> Result<(), LinuxCoreError> {
        let item = self
            .storage
            .get_item(item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item not found: {item_id}")))?;
        if item.encryption_mode == EncryptionMode::E2eeV1
            || self.is_vault_folder(item.folder_id.as_deref())?
        {
            self.share_state.block_vault_item(item_id);
            return Err(LinuxCoreError::VaultItemNotShareable);
        }
        Ok(())
    }

    fn is_share_ticket_endpoint_current(&self, ticket_endpoint: &str) -> bool {
        let Ok(normalized_ticket) = EndpointValidator::normalize(ticket_endpoint) else {
            return false;
        };
        let Ok(current) = self.resolve_share_endpoint() else {
            return false;
        };
        current == normalized_ticket
    }

    fn resolve_share_endpoint(&self) -> Result<String, LinuxCoreError> {
        if self.is_signed_in
            && let Some(ref ep) = self.auth_endpoint_url
            && let Ok(Some(tok)) = self.load_sync_token_from_keyring()
            && !tok.trim().is_empty()
        {
            return EndpointValidator::normalize(ep);
        }
        {
            let guard = self.sync_config.lock().expect("sync config lock");
            if let Some(ref cfg) = *guard {
                return EndpointValidator::normalize(&cfg.base_url);
            }
        }
        if let Some(ref ep) = self.auth_endpoint_url {
            return EndpointValidator::normalize(ep);
        }
        Err(LinuxCoreError::Auth(
            "Enter a valid HTTPS server endpoint URL (or HTTP for localhost).".to_string(),
        ))
    }

    pub fn clear_revealed_token(&mut self) {
        self.token_state.clear_revealed_token();
    }

    pub fn copy_revealed_token(&mut self) -> Option<String> {
        let token = self.token_state.revealed_token()?.token().to_string();
        self.token_state.record_copied();
        Some(token)
    }

    pub fn begin_load_tokens(&mut self) -> Result<TokenLoadTicket, LinuxCoreError> {
        let (endpoint, token) = match self.resolve_bearer_credentials(
            "Sign in or configure an owner bearer token to manage API tokens.",
        ) {
            Ok(creds) => creds,
            Err(err) => {
                self.token_state.tokens.clear();
                self.token_state.active_tokens.clear();
                self.token_state.is_loading = false;
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        Ok(self.token_state.begin_load(endpoint, token))
    }

    pub fn finish_load_tokens(
        &mut self,
        ticket: TokenLoadTicket,
        result: Result<Vec<AuthTokenRecord>, LinuxCoreError>,
    ) -> bool {
        if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.token_state.invalidate_stale_load(&ticket);
            return false;
        }
        self.token_state.finish_load(ticket, result)
    }

    pub fn load_tokens(&mut self) -> Result<Vec<AuthTokenRecord>, LinuxCoreError> {
        let ticket = self.begin_load_tokens()?;
        let client = AuthHttpClient::new();
        let res = self.runtime.block_on(client.execute_load_tokens(&ticket));
        match res {
            Ok(tokens) => {
                self.finish_load_tokens(ticket, Ok(tokens));
                Ok(self.token_state.tokens.clone())
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_load_tokens(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn begin_create_token(
        &mut self,
        request: CreateAuthTokenRequest,
    ) -> Result<TokenCreateTicket, LinuxCoreError> {
        let normalized_req = match request.normalized() {
            Ok(req) => req,
            Err(err) => {
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        let (endpoint, token) = match self.resolve_bearer_credentials(
            "Sign in or configure an owner bearer token to create API tokens.",
        ) {
            Ok(creds) => creds,
            Err(err) => {
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        Ok(self
            .token_state
            .begin_create(normalized_req, endpoint, token))
    }

    pub fn finish_create_token(
        &mut self,
        ticket: TokenCreateTicket,
        result: Result<CreatedAuthTokenResponse, LinuxCoreError>,
    ) -> Option<CreatedAuthTokenResponse> {
        if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.token_state.invalidate_stale_create(&ticket);
            return None;
        }
        self.token_state.finish_create(ticket, result)
    }

    pub fn create_token(
        &mut self,
        request: CreateAuthTokenRequest,
    ) -> Result<CreatedAuthTokenResponse, LinuxCoreError> {
        let ticket = self.begin_create_token(request)?;
        let client = AuthHttpClient::new();
        let res = self.runtime.block_on(client.execute_create_token(&ticket));
        match res {
            Ok(created) => {
                let ret = created.clone();
                self.finish_create_token(ticket, Ok(created));
                Ok(ret)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_create_token(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn create_token_from_inputs(&mut self) -> Result<CreatedAuthTokenResponse, LinuxCoreError> {
        let request = match self.token_state.build_request_from_inputs() {
            Ok(req) => req,
            Err(err) => {
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        self.create_token(request)
    }

    pub fn begin_revoke_token(
        &mut self,
        token_id: &str,
    ) -> Result<TokenRevokeTicket, LinuxCoreError> {
        let trimmed = token_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput("Token ID must not be empty.".to_string());
            self.token_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let (endpoint, token) = match self.resolve_bearer_credentials(
            "Sign in or configure an owner bearer token to revoke API tokens.",
        ) {
            Ok(creds) => creds,
            Err(err) => {
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        if let Some(active_ep) = self.token_state.active_endpoint() {
            let normalized_active = EndpointValidator::normalize(active_ep)?;
            if normalized_active != endpoint {
                let err = LinuxCoreError::Conflict(
                    "Cached tokens belong to a different server endpoint; reload tokens before revoking."
                        .to_string(),
                );
                self.token_state.error_message = Some(err.to_string());
                return Err(err);
            }
        }
        Ok(self.token_state.begin_revoke(trimmed, endpoint, token))
    }

    pub fn finish_revoke_token(
        &mut self,
        ticket: TokenRevokeTicket,
        result: Result<RevokeAuthTokenResponse, LinuxCoreError>,
    ) -> bool {
        if !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.token_state.invalidate_stale_revoke(&ticket);
            return false;
        }
        self.token_state.finish_revoke(ticket, result)
    }

    pub fn revoke_token(
        &mut self,
        token_id: &str,
    ) -> Result<RevokeAuthTokenResponse, LinuxCoreError> {
        let ticket = self.begin_revoke_token(token_id)?;
        let client = AuthHttpClient::new();
        let res = self.runtime.block_on(client.execute_revoke_token(&ticket));
        match res {
            Ok(revoked) => {
                self.finish_revoke_token(ticket, Ok(revoked.clone()));
                Ok(revoked)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_revoke_token(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn begin_load_passkeys(&mut self) -> Result<PasskeyLoadTicket, LinuxCoreError> {
        let (endpoint, token) = match self
            .resolve_bearer_credentials("Sign in with an owner session to view or manage passkeys.")
        {
            Ok(creds) => creds,
            Err(err) => {
                self.passkey_state.passkeys.clear();
                self.passkey_state.is_loading = false;
                self.passkey_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        Ok(self.passkey_state.begin_load(endpoint, token))
    }

    pub fn finish_load_passkeys(
        &mut self,
        ticket: PasskeyLoadTicket,
        result: Result<Vec<PasskeyRecord>, LinuxCoreError>,
    ) -> bool {
        if self.app_locked || !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.passkey_state.invalidate_stale_load(&ticket);
            return false;
        }
        self.passkey_state.finish_load(ticket, result)
    }

    pub fn load_passkeys(&mut self) -> Result<Vec<PasskeyRecord>, LinuxCoreError> {
        let ticket = self.begin_load_passkeys()?;
        let client = AuthHttpClient::new();
        let res = self.runtime.block_on(client.execute_load_passkeys(&ticket));
        match res {
            Ok(passkeys) => {
                self.finish_load_passkeys(ticket, Ok(passkeys));
                Ok(self.passkey_state.passkeys.clone())
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_load_passkeys(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn begin_revoke_passkey(
        &mut self,
        credential_id: &str,
    ) -> Result<PasskeyRevokeTicket, LinuxCoreError> {
        let trimmed = credential_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput(
                "Passkey credential ID must not be empty.".to_string(),
            );
            self.passkey_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let (endpoint, token) = match self
            .resolve_bearer_credentials("Sign in with an owner session to revoke passkeys.")
        {
            Ok(creds) => creds,
            Err(err) => {
                self.passkey_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        if let Some(active_ep) = self.passkey_state.active_endpoint() {
            let normalized_active = EndpointValidator::normalize(active_ep)?;
            if normalized_active != endpoint {
                let err = LinuxCoreError::Conflict(
                    "Cached passkeys belong to a different server endpoint; reload passkeys before revoking."
                        .to_string(),
                );
                self.passkey_state.error_message = Some(err.to_string());
                return Err(err);
            }
        }
        Ok(self.passkey_state.begin_revoke(trimmed, endpoint, token))
    }

    pub fn finish_revoke_passkey(
        &mut self,
        ticket: PasskeyRevokeTicket,
        result: Result<RevokePasskeyResponse, LinuxCoreError>,
    ) -> bool {
        if self.app_locked || !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.passkey_state.invalidate_stale_revoke(&ticket);
            return false;
        }
        self.passkey_state.finish_revoke(ticket, result)
    }

    pub fn revoke_passkey(
        &mut self,
        credential_id: &str,
    ) -> Result<RevokePasskeyResponse, LinuxCoreError> {
        let ticket = self.begin_revoke_passkey(credential_id)?;
        let client = AuthHttpClient::new();
        let res = self
            .runtime
            .block_on(client.execute_revoke_passkey(&ticket));
        match res {
            Ok(revoked) => {
                self.finish_revoke_passkey(ticket, Ok(revoked.clone()));
                Ok(revoked)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_revoke_passkey(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    pub fn begin_change_password(
        &mut self,
        request: ChangePasswordRequest,
    ) -> Result<PasswordChangeTicket, LinuxCoreError> {
        if let Err(err) = request.validate() {
            self.password_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let (endpoint, token) = match self.resolve_bearer_credentials(
            "Sign in with an owner session to rotate your owner password.",
        ) {
            Ok(creds) => creds,
            Err(err) => {
                self.password_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        Ok(self
            .password_state
            .begin_change_password(request, endpoint, token))
    }

    pub fn finish_change_password(
        &mut self,
        ticket: PasswordChangeTicket,
        result: Result<ChangePasswordResponse, LinuxCoreError>,
    ) -> Option<ChangePasswordResponse> {
        if self.app_locked || !self.is_share_ticket_endpoint_current(&ticket.endpoint) {
            self.password_state.invalidate_stale_change(&ticket);
            return None;
        }
        self.password_state.finish_change_password(ticket, result)
    }

    pub fn change_password(
        &mut self,
        request: ChangePasswordRequest,
    ) -> Result<ChangePasswordResponse, LinuxCoreError> {
        let ticket = self.begin_change_password(request)?;
        let client = AuthHttpClient::new();
        let res = self
            .runtime
            .block_on(client.execute_change_password(&ticket));
        match res {
            Ok(resp) => {
                let ret = resp.clone();
                self.finish_change_password(ticket, Ok(resp));
                Ok(ret)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_change_password(ticket, Err(cloned));
                Err(err)
            }
        }
    }

    fn resolve_share_credentials(&self) -> Result<(String, String), LinuxCoreError> {
        self.resolve_bearer_credentials(
            "Sign in or configure a bearer token to manage public shares.",
        )
    }

    fn resolve_bearer_credentials(
        &self,
        unauthenticated_msg: &str,
    ) -> Result<(String, String), LinuxCoreError> {
        if self.app_locked {
            return Err(LinuxCoreError::Auth("workspace is locked".to_string()));
        }
        if self.is_signed_in
            && let Some(ref ep) = self.auth_endpoint_url
            && let Ok(Some(tok)) = self.load_sync_token_from_keyring()
            && !tok.trim().is_empty()
        {
            return Ok((EndpointValidator::normalize(ep)?, tok));
        }
        let guard = self.sync_config.lock().expect("sync config lock");
        if let Some(ref cfg) = *guard
            && let Some(ref tok) = cfg.bearer_token
            && !tok.trim().is_empty()
        {
            return Ok((EndpointValidator::normalize(&cfg.base_url)?, tok.clone()));
        }
        Err(LinuxCoreError::Auth(unauthenticated_msg.to_string()))
    }

    fn clone_share_error(err: &LinuxCoreError) -> LinuxCoreError {
        match err {
            LinuxCoreError::Http { status, message } => LinuxCoreError::Http {
                status: *status,
                message: message.clone(),
            },
            LinuxCoreError::Network(m) => LinuxCoreError::Network(m.clone()),
            LinuxCoreError::InvalidInput(m) => LinuxCoreError::InvalidInput(m.clone()),
            LinuxCoreError::Conflict(m) => LinuxCoreError::Conflict(m.clone()),
            LinuxCoreError::Auth(m) => LinuxCoreError::Auth(m.clone()),
            LinuxCoreError::VaultItemNotShareable => LinuxCoreError::VaultItemNotShareable,
            other => LinuxCoreError::Network(other.to_string()),
        }
    }

    pub(crate) fn pull_mutated_items_or_tags(rep: &DeltaPullReport) -> bool {
        delta_pull_mutated_items_or_tags(rep)
    }

    pub fn open_graph_dialog(&mut self) {
        if !self.app_locked {
            self.layout.open_graph_dialog();
        }
    }

    pub fn close_graph_dialog(&mut self) {
        self.layout.close_graph_dialog();
    }

    pub fn is_item_id_vault_isolated(&self, item_id: &str) -> Result<bool, LinuxCoreError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        if self.layout.draft.selected_item_id.as_deref() == Some(trimmed)
            && self.layout.draft.is_encrypted
        {
            return Ok(true);
        }
        Ok(self.storage.is_item_vault_scoped(trimmed)?)
    }

    pub fn set_search_mode(&mut self, mode: SearchMode) {
        self.search_state.mode = mode;
    }

    pub fn prepare_remote_search(
        &self,
        request: RemoteSearchRequest,
    ) -> Result<RemoteSearchRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        if request.query.trim().is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "search query must not be empty".to_string(),
            ));
        }
        if self.storage.is_vault_folder(request.folder_id.as_deref())? {
            return Err(LinuxCoreError::Sync(SyncError::VaultForbidden(
                "Privacy Vault folders cannot use remote search".to_string(),
            )));
        }
        let engine = self.build_sync_engine()?;
        Ok(RemoteSearchRunner {
            engine,
            storage: self.storage.clone(),
            request,
        })
    }

    pub fn remote_search(
        &self,
        request: &RemoteSearchRequest,
    ) -> Result<RemoteSearchResponse, LinuxCoreError> {
        let runner = self.prepare_remote_search(request.clone())?;
        self.runtime.block_on(runner.run())
    }

    pub fn begin_search(
        &mut self,
        query: &str,
        mode: SearchMode,
        kind: Option<ItemKind>,
        folder_id: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<SearchRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let endpoint = self.current_sync_endpoint();
        let ticket = self.search_state.begin(SearchBeginParams {
            query,
            mode,
            kind,
            folder_id,
            limit,
            offset,
            endpoint,
        });
        let force_local_reason = if mode != SearchMode::Local
            && self.storage.is_vault_folder(ticket.folder_id.as_deref())?
        {
            Some("Privacy Vault folder selected — using Local FTS5 search.".to_string())
        } else {
            None
        };
        let engine = if mode == SearchMode::Local || force_local_reason.is_some() {
            None
        } else {
            self.build_sync_engine().ok()
        };
        Ok(SearchRunner {
            ticket,
            engine,
            storage: self.storage.clone(),
            vault_index: self.vault_index.clone(),
            force_local_reason,
        })
    }

    pub fn finish_search(
        &mut self,
        ticket: &SearchTicket,
        result: Result<SearchOutcome, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let token = self.current_sync_token();
        self.search_state.finish(
            ticket,
            result,
            endpoint.as_deref(),
            self.vault_unlocked,
            token.as_deref(),
        )
    }

    pub fn search_with_mode(
        &mut self,
        query: &str,
        mode: SearchMode,
        kind: Option<ItemKind>,
        folder_id: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<SearchOutcome, LinuxCoreError> {
        let runner = self.begin_search(query, mode, kind, folder_id, limit, offset)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(outcome) => {
                self.finish_search(&ticket, Ok(outcome.clone()));
                Ok(outcome)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_search(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn query_graph(
        &self,
        folder_id: Option<&str>,
        include_vault: bool,
    ) -> Result<GraphSnapshot, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let normalized_folder = folder_id.map(str::trim).filter(|s| !s.is_empty());
        if self.storage.is_vault_folder(normalized_folder)? && !self.vault_unlocked {
            return Ok(GraphSnapshot::default());
        }
        let vmk = if include_vault && self.vault_unlocked {
            self.vault_vmk.lock().expect("vmk lock").clone()
        } else {
            None
        };
        Ok(self
            .storage
            .query_graph_decrypted(normalized_folder, vmk.as_ref())?)
    }

    pub fn prepare_fetch_remote_graph(
        &self,
        folder_id: Option<&str>,
    ) -> Result<RemoteGraphRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let normalized_folder = folder_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if self.storage.is_vault_folder(normalized_folder.as_deref())? {
            return Err(LinuxCoreError::Sync(SyncError::VaultForbidden(
                "Privacy Vault folders cannot use remote graph".to_string(),
            )));
        }
        let engine = self.build_sync_engine()?;
        Ok(RemoteGraphRunner {
            engine,
            storage: self.storage.clone(),
            folder_id: normalized_folder,
        })
    }

    pub fn fetch_remote_graph(
        &self,
        folder_id: Option<&str>,
    ) -> Result<GraphSnapshot, LinuxCoreError> {
        let runner = self.prepare_fetch_remote_graph(folder_id)?;
        self.runtime.block_on(runner.run())
    }

    pub fn begin_graph_load(
        &mut self,
        folder_id: Option<&str>,
        include_vault: bool,
        prefer_remote: bool,
    ) -> Result<GraphLoadRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let endpoint = self.current_sync_endpoint();
        let effective_include_vault = if prefer_remote {
            false
        } else {
            include_vault && self.vault_unlocked
        };
        let ticket = self.graph_state.begin_load(
            folder_id,
            effective_include_vault,
            prefer_remote,
            endpoint,
        );
        let is_vault_folder = self.storage.is_vault_folder(ticket.folder_id.as_deref())?;
        let engine = if prefer_remote && !is_vault_folder {
            self.build_sync_engine().ok()
        } else {
            None
        };
        Ok(GraphLoadRunner {
            ticket,
            engine,
            storage: self.storage.clone(),
            vault_vmk: self.vault_vmk.clone(),
            is_vault_folder,
            vault_unlocked_at_start: self.vault_unlocked,
        })
    }

    pub fn finish_graph_load(
        &mut self,
        ticket: &GraphLoadTicket,
        result: Result<GraphOutcome, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let token = self.current_sync_token();
        self.graph_state.finish_load(
            ticket,
            result,
            endpoint.as_deref(),
            self.vault_unlocked,
            &self.storage,
            token.as_deref(),
        )
    }

    pub fn load_graph(
        &mut self,
        folder_id: Option<&str>,
        include_vault: bool,
        prefer_remote: bool,
    ) -> Result<GraphSnapshot, LinuxCoreError> {
        let runner = self.begin_graph_load(folder_id, include_vault, prefer_remote)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(outcome) => {
                self.finish_graph_load(&ticket, Ok(outcome));
                Ok(self.graph_state.snapshot.clone())
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_graph_load(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn cancel_graph_load(&mut self) {
        self.graph_state.cancel_load();
    }

    pub fn clear_graph_error(&mut self) {
        self.graph_state.error_message = None;
    }

    pub fn begin_resolve_graph_item(
        &mut self,
        item_id: &str,
    ) -> Result<GraphResolveRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput("item_id must not be empty".to_string());
            self.graph_state.error_message = Some(err.to_string());
            return Err(err);
        }
        if self.is_item_id_vault_isolated(trimmed)? && !self.vault_unlocked {
            let err = LinuxCoreError::VaultLocked(
                "Unlock the Privacy Vault to open this encrypted item.".to_string(),
            );
            self.graph_state.error_message = Some(err.to_string());
            return Err(err);
        }
        let needs_pull = self.get_item_snapshot(trimmed)?.is_none();
        let endpoint = self.current_sync_endpoint();
        let engine = if needs_pull {
            match self.build_sync_engine() {
                Ok(engine) => Some(engine),
                Err(err) => {
                    self.graph_state.error_message = Some(err.to_string());
                    return Err(err);
                }
            }
        } else {
            None
        };
        let ticket = self
            .graph_state
            .begin_resolve(trimmed, needs_pull, endpoint);
        Ok(GraphResolveRunner {
            ticket,
            engine,
            sync_lock: Arc::clone(&self.sync_lock),
            storage: self.storage.clone(),
            vault_vmk: self.vault_vmk.clone(),
            vault_index: self.vault_index.clone(),
            vault_index_generation: self.vault_index_generation.clone(),
        })
    }

    pub fn finish_resolve_graph_item(
        &mut self,
        ticket: &GraphResolveTicket,
        result: Result<(), LinuxCoreError>,
    ) -> Result<bool, LinuxCoreError> {
        if self.app_locked {
            return Ok(false);
        }
        let endpoint = self.current_sync_endpoint();
        if !self
            .graph_state
            .is_resolve_ticket_current(ticket, endpoint.as_deref())
        {
            return Ok(false);
        }
        self.graph_state.resolving_item_id = None;

        if let Err(err) = result {
            let token = self.current_sync_token();
            let redacted = sanitize_error(&err.to_string(), token.as_deref());
            self.graph_state.error_message = Some(redacted);
            return Err(err);
        }

        if self.is_item_id_vault_isolated(&ticket.item_id)? && !self.vault_unlocked {
            let err = LinuxCoreError::VaultLocked(
                "Unlock the Privacy Vault to open this encrypted item.".to_string(),
            );
            self.graph_state.error_message = Some(err.to_string());
            return Err(err);
        }

        if self.get_item_snapshot(&ticket.item_id)?.is_none() {
            let err = LinuxCoreError::NotFound(format!(
                "Item {} was not found after syncing with the server.",
                ticket.item_id
            ));
            self.graph_state.error_message = Some(err.to_string());
            return Err(err);
        }

        if ticket.needs_pull {
            self.search_state.invalidate_results();
        }
        self.reload_filtered_items()?;
        if let Err(err) = self.select_item(Some(&ticket.item_id)) {
            let token = self.current_sync_token();
            self.graph_state.error_message =
                Some(sanitize_error(&err.to_string(), token.as_deref()));
            return Err(err);
        }
        self.graph_state.error_message = None;
        Ok(true)
    }

    pub fn resolve_graph_item_sync(
        &mut self,
        item_id: &str,
    ) -> Result<ItemViewDetail, LinuxCoreError> {
        let runner = self.begin_resolve_graph_item(item_id)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        let opened = self.finish_resolve_graph_item(&ticket, res)?;
        if !opened {
            return Err(LinuxCoreError::Conflict(
                "item resolution was cancelled before completion".to_string(),
            ));
        }
        self.get_item_snapshot(&ticket.item_id)?
            .ok_or_else(|| LinuxCoreError::NotFound(format!("item {} not found", ticket.item_id)))
    }

    pub fn cancel_graph_resolve(&mut self) {
        self.graph_state.cancel_resolve();
    }

    pub fn prepare_get_ai_index_status(
        &self,
        item_id: &str,
    ) -> Result<DirectAiStatusRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = self.ensure_item_not_vault_isolated(item_id)?;
        let engine = self.build_sync_engine()?;
        Ok(DirectAiStatusRunner {
            engine,
            item_id: trimmed,
        })
    }

    pub fn get_ai_index_status(
        &self,
        item_id: &str,
    ) -> Result<AiIndexStatusResponse, LinuxCoreError> {
        let runner = self.prepare_get_ai_index_status(item_id)?;
        self.runtime.block_on(runner.run())
    }

    pub fn prepare_trigger_ai_reindex(
        &self,
        item_id: &str,
    ) -> Result<DirectAiReindexRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = self.ensure_item_not_vault_isolated(item_id)?;
        let engine = self.build_sync_engine()?;
        Ok(DirectAiReindexRunner {
            engine,
            item_id: trimmed,
        })
    }

    pub fn trigger_ai_reindex(&self, item_id: &str) -> Result<AiReindexResponse, LinuxCoreError> {
        let runner = self.prepare_trigger_ai_reindex(item_id)?;
        self.runtime.block_on(runner.run())
    }

    pub fn begin_refresh_ai_status(
        &mut self,
        item_id: &str,
    ) -> Result<AiStatusRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput("item_id must not be empty".to_string());
            self.ai_state.error_message = Some(err.to_string());
            return Err(err);
        }
        if self.is_item_id_vault_isolated(trimmed)? {
            self.ai_state
                .prepare_active_item_context(Some(trimmed), true);
            return Err(LinuxCoreError::Sync(SyncError::VaultForbidden(format!(
                "Privacy Vault item {trimmed} is excluded from remote AI indexing"
            ))));
        }
        let endpoint = self.current_sync_endpoint();
        let engine = match self.build_sync_engine() {
            Ok(engine) => Some(engine),
            Err(err) => {
                self.ai_state
                    .prepare_active_item_context(Some(trimmed), false);
                self.ai_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        let ticket = self.ai_state.begin_status(trimmed, endpoint, false);
        Ok(AiStatusRunner { ticket, engine })
    }

    pub fn finish_refresh_ai_status(
        &mut self,
        ticket: &AiStatusTicket,
        result: Result<AiIndexStatusResponse, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let is_vault = self
            .is_item_id_vault_isolated(&ticket.item_id)
            .unwrap_or(true);
        let endpoint = self.current_sync_endpoint();
        let token = self.current_sync_token();
        self.ai_state.finish_status(
            ticket,
            result,
            endpoint.as_deref(),
            is_vault,
            token.as_deref(),
        )
    }

    pub fn refresh_ai_status_sync(
        &mut self,
        item_id: &str,
    ) -> Result<AiIndexStatusResponse, LinuxCoreError> {
        let runner = self.begin_refresh_ai_status(item_id)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(status) => {
                self.finish_refresh_ai_status(&ticket, Ok(status.clone()));
                Ok(status)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_refresh_ai_status(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn begin_trigger_ai_reindex(
        &mut self,
        item_id: &str,
    ) -> Result<AiReindexRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            let err = LinuxCoreError::InvalidInput("item_id must not be empty".to_string());
            self.ai_state.error_message = Some(err.to_string());
            return Err(err);
        }
        if self.is_item_id_vault_isolated(trimmed)? {
            self.ai_state
                .prepare_active_item_context(Some(trimmed), true);
            return Err(LinuxCoreError::Sync(SyncError::VaultForbidden(format!(
                "Privacy Vault item {trimmed} is excluded from remote AI indexing"
            ))));
        }
        let endpoint = self.current_sync_endpoint();
        let engine = match self.build_sync_engine() {
            Ok(engine) => Some(engine),
            Err(err) => {
                self.ai_state
                    .prepare_active_item_context(Some(trimmed), false);
                self.ai_state.error_message = Some(err.to_string());
                return Err(err);
            }
        };
        let ticket = self.ai_state.begin_reindex(trimmed, endpoint, false);
        Ok(AiReindexRunner { ticket, engine })
    }

    pub fn finish_trigger_ai_reindex(
        &mut self,
        ticket: &AiReindexTicket,
        result: Result<AiReindexResponse, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let is_vault = self
            .is_item_id_vault_isolated(&ticket.item_id)
            .unwrap_or(true);
        let endpoint = self.current_sync_endpoint();
        let token = self.current_sync_token();
        self.ai_state.finish_reindex(
            ticket,
            result,
            endpoint.as_deref(),
            is_vault,
            token.as_deref(),
        )
    }

    pub fn trigger_ai_reindex_sync(
        &mut self,
        item_id: &str,
    ) -> Result<AiReindexResponse, LinuxCoreError> {
        let runner = self.begin_trigger_ai_reindex(item_id)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(resp) => {
                self.finish_trigger_ai_reindex(&ticket, Ok(resp.clone()));
                Ok(resp)
            }
            Err(err) => {
                let cloned = Self::clone_share_error(&err);
                self.finish_trigger_ai_reindex(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn get_cached_config(&self, key: &str) -> Result<Option<ConfigEntry>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = validate_config_key(key)?;
        Ok(self.storage.get_config(&trimmed)?)
    }

    pub fn list_cached_configs(
        &self,
        prefix: Option<&str>,
    ) -> Result<Vec<ConfigEntry>, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        Ok(self.storage.list_configs(prefix)?)
    }

    pub fn get_cached_ai_global_enabled(&self) -> Result<AiGlobalPolicy, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let entry = self.storage.get_config(AI_GLOBAL_ENABLED_KEY)?;
        Ok(AiGlobalPolicy::from_config_entry(entry.as_ref()))
    }

    pub fn set_local_ai_global_enabled(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicy, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        self.ensure_not_vault_rotating()?;
        self.config_state
            .bump_config_mutation_epoch(AI_GLOBAL_ENABLED_KEY);
        let entry = self.save_local_config_with_outbox(
            AI_GLOBAL_ENABLED_KEY,
            if enabled { "true" } else { "false" },
            base_revision,
            "Saved AI policy locally (pending sync).",
        )?;
        Ok(AiGlobalPolicy::from_config_entry(Some(&entry)))
    }

    pub fn clear_config_feedback(&mut self) {
        self.config_state.config_error = None;
        self.config_state.config_conflict = None;
        self.config_state.config_message = None;
    }

    pub fn clear_ai_policy_feedback(&mut self) {
        self.config_state.ai_policy_error = None;
        self.config_state.ai_policy_conflict = None;
        self.config_state.ai_policy_message = None;
    }

    pub fn begin_get_remote_config(
        &mut self,
        key: &str,
    ) -> Result<ConfigLoadRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = match validate_config_key(key) {
            Ok(k) => k,
            Err(err) => {
                self.config_state.config_error = Some(err.to_string());
                return Err(err);
            }
        };
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let ticket = self
            .config_state
            .begin_config_read(&trimmed, endpoint, sync_gen);
        let client = self.build_sync_http_client().ok();
        Ok(ConfigLoadRunner { ticket, client })
    }

    pub fn finish_get_remote_config(
        &mut self,
        ticket: &ConfigLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let token = self.current_sync_token();
        let applied = self.config_state.finish_config_read_impl(
            ticket,
            result,
            &self.storage,
            endpoint,
            sync_gen,
            token.as_deref(),
        );
        if applied {
            let _ = self.refresh_derived_keymap_state();
        }
        applied
    }

    pub fn get_remote_config(&mut self, key: &str) -> Result<ConfigLoadOutcome, LinuxCoreError> {
        let runner = self.begin_get_remote_config(key)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(exec) => {
                let is_cached_fallback = matches!(&exec, ConfigFetchExecution::OfflineFallback(_));
                if !self.finish_get_remote_config(&ticket, Ok(exec)) {
                    return Err(LinuxCoreError::Conflict(
                        "config fetch was superseded before completion".to_string(),
                    ));
                }
                if let Some(err_msg) = self.config_state.config_error.clone() {
                    return Err(LinuxCoreError::Network(err_msg));
                }
                Ok(ConfigLoadOutcome {
                    key: ticket.key,
                    entry: self.config_state.inspected_config.clone(),
                    is_cached_fallback: is_cached_fallback
                        || self.config_state.config_is_cached_fallback,
                    notice: self.config_state.config_message.clone(),
                })
            }
            Err(err) => {
                let cloned = Self::clone_config_error(&err);
                self.finish_get_remote_config(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn begin_put_remote_config(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigSaveRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let trimmed = match validate_config_key(key) {
            Ok(k) => k,
            Err(err) => {
                self.config_state.config_error = Some(err.to_string());
                return Err(err);
            }
        };
        if let Err(err) = WorkspaceConfigState::parse_json_value(value_json) {
            self.config_state.config_error = Some(err.to_string());
            return Err(err);
        }
        if let Err(err) = validate_keymap_config_value(&trimmed, value_json) {
            self.config_state.config_error = Some(err.to_string());
            return Err(err);
        }
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let ticket = self.config_state.begin_config_write(
            &trimmed,
            value_json.trim(),
            base_revision,
            endpoint,
            sync_gen,
        );
        let client = self.build_sync_http_client().ok();
        Ok(ConfigSaveRunner { ticket, client })
    }

    pub fn finish_put_remote_config(
        &mut self,
        ticket: &ConfigSaveTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        if !self
            .config_state
            .is_config_write_ticket_current(ticket, endpoint, sync_gen)
        {
            return false;
        }
        self.config_state.is_saving_config = false;
        self.config_state.saving_config_key = None;
        if !self
            .config_state
            .is_ai_global_write_current(ticket.ai_global_write_generation)
            || !self
                .config_state
                .is_key_incarnation_current(&ticket.key, ticket.key_incarnation)
        {
            let _ = self.reload_cached_config_state();
            return false;
        }
        self.config_state.bump_config_mutation_epoch(&ticket.key);
        let token = self.current_sync_token();
        let mut local_keymap_overrides_saved = false;
        match result {
            Ok(ConfigSaveExecution::SavedRemote(entry)) => {
                if let Ok(false) = self.config_state.apply_saved_remote_config(
                    &entry,
                    &self.storage,
                    token.as_deref(),
                ) {
                    return false;
                }
                if entry.key == CONFIG_KEYMAP_OVERRIDES {
                    local_keymap_overrides_saved = true;
                }
            }
            Ok(ConfigSaveExecution::OfflineFallback) => {
                let notice = if self.is_sync_configured() || self.is_signed_in() {
                    "Server unreachable — saved config locally for sync."
                } else {
                    "Sync not configured — saved config locally for sync."
                };
                if self
                    .save_local_config_with_outbox(
                        &ticket.key,
                        &ticket.value_json,
                        ticket.base_revision,
                        notice,
                    )
                    .is_ok()
                    && ticket.key == CONFIG_KEYMAP_OVERRIDES
                {
                    local_keymap_overrides_saved = true;
                }
            }
            Ok(ConfigSaveExecution::Conflict {
                base_revision,
                current_revision,
                latest_entry,
                message,
            }) => {
                self.config_state.apply_config_conflict(
                    ConfigConflictInput {
                        key: ticket.key.clone(),
                        base_revision,
                        current_revision,
                        latest_entry,
                        message,
                    },
                    &self.storage,
                    token.as_deref(),
                );
            }
            Err(err) => {
                let msg = sanitize_error(&err.to_string(), token.as_deref());
                self.config_state.config_error = Some(msg.clone());
                if ticket.key == AI_GLOBAL_ENABLED_KEY {
                    self.config_state.ai_policy_error = Some(msg);
                }
            }
        }
        let _ = self.refresh_derived_keymap_state_with_local_save(local_keymap_overrides_saved);
        true
    }

    pub fn put_remote_config(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigSaveOutcome, LinuxCoreError> {
        let runner = self.begin_put_remote_config(key, value_json, base_revision)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(exec) => {
                let is_conflict = matches!(&exec, ConfigSaveExecution::Conflict { .. });
                let is_local = matches!(&exec, ConfigSaveExecution::OfflineFallback);
                if !self.finish_put_remote_config(&ticket, Ok(exec)) {
                    return Err(LinuxCoreError::Conflict(
                        "config update was superseded before completion".to_string(),
                    ));
                }
                if is_conflict || self.config_state.config_conflict.is_some() {
                    let msg = self
                        .config_state
                        .config_conflict
                        .as_ref()
                        .map(|c| c.message.clone())
                        .unwrap_or_else(|| "config revision conflict".to_string());
                    return Err(LinuxCoreError::Conflict(msg));
                }
                if let Some(err_msg) = self.config_state.config_error.clone() {
                    return Err(LinuxCoreError::Storage(StorageError::Validation(err_msg)));
                }
                let entry =
                    self.config_state.inspected_config.clone().ok_or_else(|| {
                        LinuxCoreError::NotFound("saved config missing".to_string())
                    })?;
                Ok(ConfigSaveOutcome {
                    entry,
                    is_local_fallback: is_local,
                    notice: self.config_state.config_message.clone(),
                })
            }
            Err(err) => {
                let cloned = Self::clone_config_error(&err);
                self.finish_put_remote_config(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn begin_refresh_ai_global_policy(
        &mut self,
    ) -> Result<AiGlobalPolicyLoadRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let ticket = self.config_state.begin_policy_read(endpoint, sync_gen);
        let client = self.build_sync_http_client().ok();
        Ok(AiGlobalPolicyLoadRunner { ticket, client })
    }

    pub fn finish_refresh_ai_global_policy(
        &mut self,
        ticket: &AiGlobalPolicyLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let token = self.current_sync_token();
        self.config_state.finish_policy_read_impl(
            ticket,
            result,
            &self.storage,
            endpoint,
            sync_gen,
            token.as_deref(),
        )
    }

    pub fn get_ai_global_enabled(&mut self) -> Result<AiGlobalPolicyOutcome, LinuxCoreError> {
        let runner = self.begin_refresh_ai_global_policy()?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(exec) => {
                let is_cached = matches!(&exec, ConfigFetchExecution::OfflineFallback(_));
                if !self.finish_refresh_ai_global_policy(&ticket, Ok(exec)) {
                    return Err(LinuxCoreError::Conflict(
                        "AI global policy fetch was superseded before completion".to_string(),
                    ));
                }
                if let Some(err_msg) = self.config_state.ai_policy_error.clone() {
                    return Err(LinuxCoreError::Network(err_msg));
                }
                Ok(AiGlobalPolicyOutcome {
                    policy: self.config_state.ai_global_policy.clone(),
                    is_cached_fallback: is_cached || self.config_state.ai_policy_is_cached_fallback,
                    notice: self.config_state.ai_policy_message.clone(),
                })
            }
            Err(err) => {
                let cloned = Self::clone_config_error(&err);
                self.finish_refresh_ai_global_policy(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    pub fn begin_set_ai_global_enabled(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicyUpdateRunner, LinuxCoreError> {
        self.ensure_workspace_unlocked()?;
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        let client = self.build_sync_http_client().ok();
        let effective_base_revision = if client.is_some() {
            base_revision.or(self.config_state.ai_global_policy.revision)
        } else {
            base_revision
        };
        let ticket = self.config_state.begin_policy_write(
            enabled,
            effective_base_revision,
            endpoint,
            sync_gen,
        );
        Ok(AiGlobalPolicyUpdateRunner { ticket, client })
    }

    pub fn finish_set_ai_global_enabled(
        &mut self,
        ticket: &AiGlobalPolicyUpdateTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool {
        if self.app_locked {
            return false;
        }
        let endpoint = self.current_sync_endpoint();
        let sync_gen = self.current_sync_config_generation();
        if !self
            .config_state
            .is_policy_write_ticket_current(ticket, endpoint, sync_gen)
        {
            return false;
        }
        self.config_state.is_updating_ai_policy = false;
        if !self
            .config_state
            .is_ai_global_write_current(Some(ticket.ai_global_write_generation))
            || !self
                .config_state
                .is_key_incarnation_current(AI_GLOBAL_ENABLED_KEY, ticket.key_incarnation)
        {
            let _ = self.reload_cached_config_state();
            return false;
        }
        self.config_state
            .bump_config_mutation_epoch(AI_GLOBAL_ENABLED_KEY);
        let token = self.current_sync_token();
        match result {
            Ok(ConfigSaveExecution::SavedRemote(entry)) => {
                if let Ok(false) = self.config_state.apply_saved_remote_config(
                    &entry,
                    &self.storage,
                    token.as_deref(),
                ) {
                    return false;
                }
            }
            Ok(ConfigSaveExecution::OfflineFallback) => {
                let notice = if self.is_sync_configured() || self.is_signed_in() {
                    "Server unreachable — saved AI policy locally for sync."
                } else {
                    "Sync not configured — saved AI policy locally for sync."
                };
                let value_json = if ticket.enabled { "true" } else { "false" };
                let _ = self.save_local_config_with_outbox(
                    AI_GLOBAL_ENABLED_KEY,
                    value_json,
                    ticket.base_revision,
                    notice,
                );
            }
            Ok(ConfigSaveExecution::Conflict {
                base_revision,
                current_revision,
                latest_entry,
                message,
            }) => {
                self.config_state.apply_config_conflict(
                    ConfigConflictInput {
                        key: AI_GLOBAL_ENABLED_KEY.to_string(),
                        base_revision,
                        current_revision,
                        latest_entry,
                        message,
                    },
                    &self.storage,
                    token.as_deref(),
                );
            }
            Err(err) => {
                self.config_state.ai_policy_error =
                    Some(sanitize_error(&err.to_string(), token.as_deref()));
            }
        }
        let _ = self.refresh_derived_keymap_state();
        true
    }

    pub fn set_ai_global_enabled(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicyOutcome, LinuxCoreError> {
        let runner = self.begin_set_ai_global_enabled(enabled, base_revision)?;
        let ticket = runner.ticket().clone();
        let res = self.runtime.block_on(runner.run());
        match res {
            Ok(exec) => {
                let is_conflict = matches!(&exec, ConfigSaveExecution::Conflict { .. });
                let is_local = matches!(&exec, ConfigSaveExecution::OfflineFallback);
                if !self.finish_set_ai_global_enabled(&ticket, Ok(exec)) {
                    return Err(LinuxCoreError::Conflict(
                        "AI global policy update was superseded before completion".to_string(),
                    ));
                }
                if is_conflict || self.config_state.ai_policy_conflict.is_some() {
                    let msg = self
                        .config_state
                        .ai_policy_conflict
                        .as_ref()
                        .map(|c| c.message.clone())
                        .unwrap_or_else(|| "config revision conflict".to_string());
                    return Err(LinuxCoreError::Conflict(msg));
                }
                if let Some(err_msg) = self.config_state.ai_policy_error.clone() {
                    return Err(LinuxCoreError::Storage(StorageError::Validation(err_msg)));
                }
                Ok(AiGlobalPolicyOutcome {
                    policy: self.config_state.ai_global_policy.clone(),
                    is_cached_fallback: is_local || self.config_state.ai_policy_is_cached_fallback,
                    notice: self.config_state.ai_policy_message.clone(),
                })
            }
            Err(err) => {
                let cloned = Self::clone_config_error(&err);
                self.finish_set_ai_global_enabled(&ticket, Err(err));
                Err(cloned)
            }
        }
    }

    fn save_local_config_with_outbox(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
        notice: &str,
    ) -> Result<ConfigEntry, LinuxCoreError> {
        let trimmed = validate_config_key(key)?;
        let parsed = WorkspaceConfigState::parse_json_value(value_json)?;
        let effective_base = match base_revision {
            Some(rev) => Some(rev),
            None => self.storage.get_config(&trimmed)?.map(|e| e.revision),
        };
        let ts = now_ms();
        let entry = match self
            .storage
            .set_config(&trimmed, parsed, effective_base, ts)
        {
            Ok(entry) => entry,
            Err(StorageError::RevisionConflict { expected, actual }) => {
                let existing = self.storage.get_config(&trimmed).ok().flatten();
                let msg = format!(
                    "config revision conflict for '{trimmed}': expected rev {expected}, local rev {actual}"
                );
                let notice = ConfigConflictNotice {
                    key: trimmed.clone(),
                    base_revision: Some(expected),
                    current_revision: Some(actual),
                    current_entry: existing.clone(),
                    message: msg.clone(),
                };
                self.config_state.config_conflict = Some(notice.clone());
                self.config_state.config_error = Some(msg.clone());
                if trimmed == AI_GLOBAL_ENABLED_KEY {
                    self.config_state.ai_policy_conflict = Some(notice);
                    self.config_state.ai_policy_error = Some(msg.clone());
                }
                return Err(LinuxCoreError::Conflict(msg));
            }
            Err(err) => {
                self.config_state.config_error = Some(err.to_string());
                if trimmed == AI_GLOBAL_ENABLED_KEY {
                    self.config_state.ai_policy_error = Some(err.to_string());
                }
                return Err(err.into());
            }
        };
        self.enqueue_config_upsert(&trimmed, effective_base, &entry, ts)?;
        self.outbox_pending = self.storage.count_outbox_pending()? as u64;
        self.config_state.inspected_config = Some(entry.clone());
        self.config_state.config_is_cached_fallback = true;
        self.config_state.config_conflict = None;
        self.config_state.config_error = None;
        self.config_state.config_message = Some(notice.to_string());
        self.config_state.cached_configs = self.storage.list_configs(None)?;
        if trimmed == AI_GLOBAL_ENABLED_KEY {
            self.config_state.ai_global_policy = AiGlobalPolicy::from_config_entry(Some(&entry));
            self.config_state.ai_policy_is_cached_fallback = true;
            self.config_state.ai_policy_conflict = None;
            self.config_state.ai_policy_error = None;
            self.config_state.ai_policy_message = Some(notice.to_string());
        }
        Ok(entry)
    }

    fn has_pending_sync_config_changes(&self, prev_synced_seq: u64) -> bool {
        let seq_changed = self.storage.last_synced_seq().ok() != Some(prev_synced_seq);
        let epochs_changed = self
            .storage
            .get_config_delete_epochs()
            .ok()
            .is_some_and(|epochs| self.config_state.has_unobserved_delete_epochs(&epochs));
        seq_changed || epochs_changed
    }

    fn reload_cached_config_state(&mut self) -> Result<(), LinuxCoreError> {
        if self.app_locked {
            return Ok(());
        }
        let sync_ready = self.is_signed_in || self.is_sync_configured();
        self.config_state
            .reload_cached_from_storage(&self.storage, sync_ready)?;
        self.refresh_derived_keymap_state()
    }

    fn current_sync_config_generation(&self) -> u64 {
        self.sync_config_generation.load(Ordering::SeqCst)
    }

    fn clone_config_error(err: &LinuxCoreError) -> LinuxCoreError {
        match err {
            LinuxCoreError::Sync(SyncError::Unauthorized { status, message }) => {
                LinuxCoreError::Sync(SyncError::Unauthorized {
                    status: *status,
                    message: message.clone(),
                })
            }
            LinuxCoreError::Sync(SyncError::ScopeForbidden { status, message }) => {
                LinuxCoreError::Sync(SyncError::ScopeForbidden {
                    status: *status,
                    message: message.clone(),
                })
            }
            LinuxCoreError::Sync(SyncError::ConfigConflict {
                key,
                base_revision,
                current_revision,
                etag,
                message,
            }) => LinuxCoreError::Sync(SyncError::ConfigConflict {
                key: key.clone(),
                base_revision: *base_revision,
                current_revision: *current_revision,
                etag: etag.clone(),
                message: message.clone(),
            }),
            LinuxCoreError::Sync(SyncError::HttpStatus {
                status,
                message,
                body,
                retry_after_ms,
            }) => LinuxCoreError::Sync(SyncError::HttpStatus {
                status: *status,
                message: message.clone(),
                body: body.clone(),
                retry_after_ms: *retry_after_ms,
            }),
            LinuxCoreError::Sync(SyncError::InvalidRequest(m)) => {
                LinuxCoreError::Sync(SyncError::InvalidRequest(m.clone()))
            }
            LinuxCoreError::Sync(SyncError::InvalidResponse(m)) => {
                LinuxCoreError::Sync(SyncError::InvalidResponse(m.clone()))
            }
            other => Self::clone_share_error(other),
        }
    }

    fn ensure_workspace_unlocked(&self) -> Result<(), LinuxCoreError> {
        if self.app_locked {
            return Err(LinuxCoreError::Auth(
                "Workspace is locked. Enter your local PIN first.".to_string(),
            ));
        }
        Ok(())
    }

    fn ensure_item_not_vault_isolated(&self, item_id: &str) -> Result<String, LinuxCoreError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "item_id must not be empty".to_string(),
            ));
        }
        if self.is_item_id_vault_isolated(trimmed)? {
            return Err(LinuxCoreError::Sync(SyncError::VaultForbidden(format!(
                "Privacy Vault item {trimmed} is excluded from remote AI indexing"
            ))));
        }
        Ok(trimmed.to_string())
    }

    fn current_sync_endpoint(&self) -> Option<String> {
        if let Some(cfg) = self.sync_config.lock().expect("sync config lock").as_ref() {
            return EndpointValidator::normalize(&cfg.base_url).ok();
        }
        self.auth_endpoint_url
            .as_deref()
            .and_then(|ep| EndpointValidator::normalize(ep).ok())
    }

    fn current_sync_token(&self) -> Option<String> {
        if let Some(cfg) = self.sync_config.lock().expect("sync config lock").as_ref()
            && let Some(ref tok) = cfg.bearer_token
        {
            return Some(tok.clone());
        }
        if self.is_signed_in {
            return self.load_sync_token_from_keyring().ok().flatten();
        }
        None
    }
}

pub fn supports_in_editor_find(item: &ItemView) -> bool {
    if item.decryption_locked {
        return false;
    }
    match item.kind {
        ItemKind::Markdown
        | ItemKind::Plaintext
        | ItemKind::Html
        | ItemKind::Json
        | ItemKind::Xml => true,
        ItemKind::Jsonl => item.blob_sha256.is_none(),
        ItemKind::Link | ItemKind::Image | ItemKind::Audio | ItemKind::Video | ItemKind::File => {
            false
        }
    }
}

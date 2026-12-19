use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use typica_crypto::{
    DecryptedItemData, EncryptionMeta, KdfParams, RecoveryKey, VaultMasterKey, decrypt_item_blob,
    derive_vault_master_key, encrypt_inline_item, hash_pin, setup_vault_credentials,
    unwrap_conflict_copy_dek, unwrap_dek, unwrap_vmk_with_recovery_key, verify_pin,
    verify_vault_key_check,
};
use typica_formats::{
    build_export_json_value, extension_for_item, extract_links_from_text, is_text_item_kind,
    is_text_preview_eligible, render_markdown_export, sanitize_export_filename,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, FolderCreate,
    FolderPatch, Item, ItemCreate, ItemDetail, ItemLink, ItemPatch, PushMutation, SyncEntityType,
    SyncOp,
};
use typica_storage::{
    BlobCache, DateFilterField, ItemFilter, LocalSearchQuery, Storage, VaultSearchIndex,
    VaultTransitionOptions,
};
use typica_sync::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, DeltaPullReport, RemoteSearchRequest,
    SYNC_STATE_VAULT_CHECK, SYNC_STATE_VAULT_SALT, SYNC_STATE_VAULT_WRAPPED_RECOVERY,
    SyncClientConfig, SyncEngine, SyncEngineConfig, SyncError, SyncHttpClient, SyncNotification,
    WatchOptions, WatchStopReason, rotate_vault_local, rotate_vault_with_remote_sync,
};

use crate::error::FfiError;
use crate::keymap::FfiKeymapMode;
use crate::theme::{FfiResolvedTheme, builtin_theme_presets, resolve_theme};
use crate::types::{
    FfiAiGlobalPolicy, FfiAiIndexStatusResult, FfiAiReindexResult, FfiColdStartSnapshot,
    FfiConfigEntry, FfiExportFormat, FfiExportedItem, FfiFolder, FfiFolderPatch, FfiGraphSnapshot,
    FfiItem, FfiItemCreate, FfiItemDetail, FfiItemFilter, FfiItemKind, FfiItemLinkNeighbor,
    FfiItemPatch, FfiItemRevision, FfiRemoteSearchMode, FfiRemoteSearchResult, FfiSearchHit,
    FfiSyncConfig, FfiSyncReport, FfiTag, FfiVaultRotationResult, FfiVaultSetupResult,
    FfiWatchReport,
};

const SYNC_STATE_LAST_OPEN_ITEM: &str = "last_open_item_id";
const SYNC_STATE_LOCAL_PIN_HASH: &str = "local_pin_hash";
const DEFAULT_VAULT_KEY_ID: &str = "vk_1";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_uuid() -> Result<String, FfiError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| FfiError::InvalidInput {
        message: e.to_string(),
    })?;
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

struct DecryptedFfiFields {
    title: Option<String>,
    content: Option<Option<String>>,
    locked: bool,
}

#[derive(uniffi::Object)]
pub struct TypicaWorkspace {
    storage: Arc<Storage>,
    blobs_dir: PathBuf,
    blob_max_bytes: u64,
    blob_cache: Mutex<BlobCache>,
    vault_vmk: Mutex<Option<VaultMasterKey>>,
    vault_index: Mutex<Option<VaultSearchIndex>>,
    vault_index_generation: AtomicU64,
    sync_config: Mutex<Option<FfiSyncConfig>>,
    runtime: tokio::runtime::Runtime,
}

impl TypicaWorkspace {
    fn from_storage(
        storage: Storage,
        blobs_dir: PathBuf,
        max_bytes: u64,
    ) -> Result<Arc<Self>, FfiError> {
        fs::create_dir_all(&blobs_dir)?;
        let blob_cache = BlobCache::new(&blobs_dir, max_bytes)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        Ok(Arc::new(Self {
            storage: Arc::new(storage),
            blobs_dir,
            blob_max_bytes: max_bytes,
            blob_cache: Mutex::new(blob_cache),
            vault_vmk: Mutex::new(None),
            vault_index: Mutex::new(None),
            vault_index_generation: AtomicU64::new(0),
            sync_config: Mutex::new(None),
            runtime,
        }))
    }

    fn resolve_or_create_tag_ids(
        &self,
        names: &[String],
        ts: i64,
    ) -> Result<Vec<String>, FfiError> {
        let mut ids = Vec::new();
        for raw in names {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(existing) = self.storage.get_tag_by_name(trimmed)? {
                if !ids.contains(&existing.id) {
                    ids.push(existing.id);
                }
            } else {
                let created = self.storage.create_tag(None, trimmed, None, ts)?;
                let created_id = created.id.clone();
                ids.push(created_id.clone());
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

    fn list_all_items(&self, mut filter: ItemFilter) -> Result<Vec<Item>, FfiError> {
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

    fn is_vault_folder(&self, folder_id: Option<&str>) -> Result<bool, FfiError> {
        Ok(self.storage.is_vault_folder(folder_id)?)
    }

    fn ensure_folder_move_preserves_vault_isolation(
        &self,
        folder_id: &str,
        new_parent_id: &str,
    ) -> Result<(), FfiError> {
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
                return Err(FfiError::InvalidInput {
                    message: "cannot move folder containing unencrypted items into a vault folder"
                        .to_string(),
                });
            }
        }
        Ok(())
    }

    fn enqueue_entity_mutation(
        &self,
        entity_type: SyncEntityType,
        entity_id: String,
        op: SyncOp,
        permanent: Option<bool>,
        data: Option<Value>,
        ts: i64,
    ) -> Result<(), FfiError> {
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

    fn ensure_item_not_vault(&self, item_id: &str) -> Result<(), FfiError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Err(FfiError::InvalidInput {
                message: "item_id must not be empty".to_string(),
            });
        }
        if self.storage.is_item_vault_scoped(trimmed)? {
            return Err(FfiError::InvalidInput {
                message: format!(
                    "encrypted or vault-scoped item {trimmed} is excluded from remote AI indexing"
                ),
            });
        }
        Ok(())
    }

    fn update_vault_index_for_detail(
        &self,
        detail: &ItemDetail,
        title: String,
        content_inline: Option<String>,
    ) -> Result<(), FfiError> {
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

    fn encrypt_inline_fields(
        &self,
        item_id: &str,
        title: &str,
        content_inline: Option<&str>,
        locked_message: &str,
    ) -> Result<(String, Option<String>, Value), FfiError> {
        let vmk_guard = self.vault_vmk.lock().expect("vmk lock");
        let vmk = vmk_guard.as_ref().ok_or_else(|| FfiError::VaultLocked {
            message: locked_message.to_string(),
        })?;
        let enc = encrypt_inline_item(vmk, DEFAULT_VAULT_KEY_ID, item_id, title, content_inline)?;
        let meta_val = serde_json::to_value(&enc.encryption_meta)?;
        Ok((
            ENCRYPTED_TITLE_PLACEHOLDER.to_string(),
            enc.content_inline,
            meta_val,
        ))
    }

    fn sync_links_for_item(&self, item: &Item) -> Result<(), FfiError> {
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

    fn enqueue_item_upsert(
        &self,
        detail: &ItemDetail,
        base_revision: Option<u64>,
        ts: i64,
    ) -> Result<(), FfiError> {
        let item = &detail.item;
        let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
        let mut data = json!({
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
            "tags": tag_names
        });
        if item.encryption_mode == EncryptionMode::E2eeV1 {
            data["extracted_text"] = Value::Null;
        }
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

    fn current_vault_master_key(&self, locked_message: &str) -> Result<VaultMasterKey, FfiError> {
        self.vault_vmk
            .lock()
            .expect("vmk lock")
            .clone()
            .ok_or_else(|| FfiError::VaultLocked {
                message: locked_message.to_string(),
            })
    }

    fn decrypt_for_ffi(&self, item: &Item) -> Result<DecryptedFfiFields, FfiError> {
        if item.encryption_mode != EncryptionMode::E2eeV1 {
            return Ok(DecryptedFfiFields {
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
            return Ok(DecryptedFfiFields {
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content: Some(None),
                locked: true,
            });
        };
        let dec = self.storage.decrypt_e2ee_inline_item(&vmk, item, None)?;
        Ok(DecryptedFfiFields {
            title: Some(dec.title),
            content: Some(dec.content_inline),
            locked: false,
        })
    }

    fn decrypt_for_ffi_snapshot(&self, item: &Item) -> Result<DecryptedFfiFields, FfiError> {
        match self.decrypt_for_ffi(item) {
            Ok(dec) => Ok(dec),
            Err(FfiError::Auth { .. }) => Ok(DecryptedFfiFields {
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content: Some(None),
                locked: true,
            }),
            Err(err) => Err(err),
        }
    }

    fn to_ffi_item(&self, item: Item) -> Result<FfiItem, FfiError> {
        let dec = self.decrypt_for_ffi_snapshot(&item)?;
        Ok(FfiItem::from_model(
            item,
            dec.title,
            dec.content,
            dec.locked,
        ))
    }

    fn to_ffi_detail(&self, detail: ItemDetail) -> Result<FfiItemDetail, FfiError> {
        let dec = self.decrypt_for_ffi(&detail.item)?;
        Ok(FfiItemDetail::from_model(
            detail,
            dec.title,
            dec.content,
            dec.locked,
        ))
    }

    fn to_ffi_detail_snapshot(&self, detail: ItemDetail) -> Result<FfiItemDetail, FfiError> {
        let dec = self.decrypt_for_ffi_snapshot(&detail.item)?;
        Ok(FfiItemDetail::from_model(
            detail,
            dec.title,
            dec.content,
            dec.locked,
        ))
    }

    fn resolve_active_theme(&self) -> Result<FfiResolvedTheme, FfiError> {
        if let Some(entry) = self.storage.get_config("theme.active")?
            && let Some(id) = entry.value.as_str()
            && let Ok(theme) = resolve_theme(id.to_string())
        {
            return Ok(theme);
        }
        builtin_theme_presets()
            .into_iter()
            .next()
            .ok_or_else(|| FfiError::NotFound {
                message: "no built-in theme presets available".to_string(),
            })
    }

    fn resolve_keymap_mode(&self) -> Result<FfiKeymapMode, FfiError> {
        if let Some(entry) = self.storage.get_config("editor.keymap_mode")?
            && let Some(mode_str) = entry.value.as_str()
        {
            return Ok(match mode_str {
                "vim" => FfiKeymapMode::Vim,
                "emacs" => FfiKeymapMode::Emacs,
                _ => FfiKeymapMode::Default,
            });
        }
        Ok(FfiKeymapMode::Default)
    }

    fn build_sync_engine(&self) -> Result<SyncEngine, FfiError> {
        let guard = self.sync_config.lock().expect("sync config lock");
        let cfg_in = guard.as_ref().ok_or_else(|| FfiError::Auth {
            message: "sync is not configured".to_string(),
        })?;
        let mut cfg = SyncClientConfig::new(cfg_in.base_url.clone());
        cfg.bearer_token = cfg_in.bearer_token.clone();
        let client = SyncHttpClient::new(cfg)?;
        let engine = SyncEngine::new(
            client,
            self.storage.clone(),
            SyncEngineConfig {
                blobs_dir: Some(self.blobs_dir.clone()),
                blob_max_bytes: self.blob_max_bytes,
                ..SyncEngineConfig::default()
            },
        )?;
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        engine.set_vault_master_key(vmk);
        Ok(engine)
    }

    fn ensure_valid_sha256(sha256: &str) -> Result<(), FfiError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(FfiError::InvalidInput {
                message: format!("invalid sha256: {sha256}"),
            });
        }
        Ok(())
    }

    fn set_local_config_value(
        &self,
        key: &str,
        value: Value,
        base_revision: Option<u64>,
    ) -> Result<typica_model::ConfigEntry, FfiError> {
        let trimmed = key.trim();
        let ts = now_ms();
        let effective_base_revision = match base_revision {
            Some(rev) => Some(rev),
            None => self
                .storage
                .get_config(trimmed)?
                .map(|entry| entry.revision),
        };
        let entry = self
            .storage
            .set_config(trimmed, value, effective_base_revision, ts)?;
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type: SyncEntityType::Config,
            entity_id: Some(entry.key.clone()),
            op: SyncOp::Upsert,
            base_revision: effective_base_revision,
            permanent: None,
            data: Some(serde_json::to_value(&entry)?),
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        Ok(entry)
    }

    fn pull_mutated_items_or_tags(rep: &DeltaPullReport) -> bool {
        rep.items_upserted > 0
            || rep.items_deleted > 0
            || rep.tags_upserted > 0
            || rep.tags_deleted > 0
    }

    fn install_vault_index(&self, target_vmk: Option<VaultMasterKey>) -> Result<(), FfiError> {
        const MAX_REFRESH_RETRIES: usize = 4;
        for _ in 0..MAX_REFRESH_RETRIES {
            let (vmk, start_gen) = {
                let vmk_guard = self.vault_vmk.lock().expect("vmk lock");
                let vmk = match target_vmk.as_ref() {
                    Some(vmk) => vmk.clone(),
                    None => match vmk_guard.as_ref() {
                        Some(vmk) => vmk.clone(),
                        None => return Ok(()),
                    },
                };
                let _idx_guard = self.vault_index.lock().expect("vault idx lock");
                (vmk, self.vault_index_generation.load(Ordering::SeqCst))
            };
            if target_vmk.is_some() {
                let _ = self.storage.rekey_all_verified_conflict_copies(&vmk)?;
            }
            let refreshed = VaultSearchIndex::unlock_from_storage(&self.storage, &vmk)?;
            let mut vmk_guard = self.vault_vmk.lock().expect("vmk lock");
            if target_vmk.is_none() && vmk_guard.is_none() {
                return Ok(());
            }
            let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
            if self.vault_index_generation.load(Ordering::SeqCst) == start_gen {
                if let Some(vmk) = target_vmk {
                    *vmk_guard = Some(vmk);
                }
                *idx_guard = Some(refreshed);
                self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
        }

        let mut vmk_guard = self.vault_vmk.lock().expect("vmk lock");
        let vmk = match target_vmk.as_ref() {
            Some(vmk) => vmk.clone(),
            None => match vmk_guard.as_ref() {
                Some(vmk) => vmk.clone(),
                None => return Ok(()),
            },
        };
        let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
        if target_vmk.is_some() {
            let _ = self.storage.rekey_all_verified_conflict_copies(&vmk)?;
        }
        let refreshed = VaultSearchIndex::unlock_from_storage(&self.storage, &vmk)?;
        if target_vmk.is_some() {
            *vmk_guard = Some(vmk);
        }
        *idx_guard = Some(refreshed);
        self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn refresh_vault_index_if_unlocked(&self) -> Result<(), FfiError> {
        self.install_vault_index(None)
    }

    fn parse_recovery_key(raw: &str) -> Result<RecoveryKey, FfiError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(FfiError::InvalidInput {
                message: "recovery key must not be empty".to_string(),
            });
        }
        if trimmed.split_whitespace().count() == 24 {
            Ok(RecoveryKey::from_mnemonic(trimmed)?)
        } else {
            Ok(RecoveryKey::from_base32(trimmed)?)
        }
    }

    fn unwrap_vmk_from_recovery_input(
        &self,
        recovery_input: &str,
    ) -> Result<VaultMasterKey, FfiError> {
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault is not configured".to_string(),
            })?;
        let wrapped = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault recovery payload is missing".to_string(),
            })?;
        let rk = Self::parse_recovery_key(recovery_input)?;
        let old_vmk = unwrap_vmk_with_recovery_key(&rk, &wrapped)?;
        if !verify_vault_key_check(&old_vmk, &check)? {
            return Err(FfiError::Auth {
                message: "recovery key does not match configured vault".to_string(),
            });
        }
        Ok(old_vmk)
    }

    fn create_item_inner(
        &self,
        input: FfiItemCreate,
        blob_sha256: Option<String>,
        mime_type: Option<String>,
        actor: String,
    ) -> Result<FfiItemDetail, FfiError> {
        let ts = now_ms();
        let item_id = match input.id {
            Some(id) => id,
            None => new_uuid()?,
        };
        let kind: typica_model::ItemKind = input.kind.into();
        let folder_is_vault = self.is_vault_folder(input.folder_id.as_deref())?;
        let should_encrypt = input.encrypt || folder_is_vault;
        if should_encrypt && blob_sha256.is_some() {
            return Err(FfiError::InvalidInput {
                message: "cannot create unencrypted blob-backed item in vault or E2EE mode"
                    .to_string(),
            });
        }
        let tag_ids = self.resolve_or_create_tag_ids(&input.tag_names, ts)?;
        let resolved_mime_type = mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| kind.default_mime_type().to_string());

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
                kind,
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
                    Some(tag_ids.clone())
                },
            },
            &actor,
            ts,
        )?;

        self.sync_links_for_item(&detail.item)?;
        self.update_vault_index_for_detail(&detail, input.title, input.content_inline)?;
        self.enqueue_item_upsert(&detail, None, ts)?;
        let reloaded = self.storage.get_item_detail(&item_id)?.unwrap_or(detail);
        self.to_ffi_detail(reloaded)
    }

    fn resolve_local_blob_bytes(
        &self,
        item: &Item,
        sha256: &str,
        vmk: Option<&VaultMasterKey>,
    ) -> Result<Option<Vec<u8>>, FfiError> {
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
                let master_key = vmk.ok_or_else(|| FfiError::VaultLocked {
                    message: "vault must be unlocked before exporting an E2EE blob".to_string(),
                })?;
                let meta_val = item
                    .encryption_meta
                    .as_ref()
                    .ok_or_else(|| FfiError::Crypto {
                        message: "missing encryption_meta".to_string(),
                    })?;
                let meta: EncryptionMeta = serde_json::from_value(meta_val.clone())?;
                let (dek, aad_item_id) = if let Some(src) =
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
                return Ok(Some(decrypt_item_blob(&dek, aad_item_id, &raw_bytes)?));
            }
        }
        Ok(Some(raw_bytes))
    }

    fn resolve_text_body(
        &self,
        item: &Item,
        inline_body: Option<String>,
        vmk: Option<&VaultMasterKey>,
    ) -> Result<Option<String>, FfiError> {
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
}

#[uniffi::export]
impl TypicaWorkspace {
    #[uniffi::constructor]
    pub fn open(
        db_path: String,
        blobs_dir: String,
        blob_max_bytes: u64,
    ) -> Result<Arc<Self>, FfiError> {
        let db = PathBuf::from(&db_path);
        if let Some(parent) = db.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let storage = Storage::open(db)?;
        Self::from_storage(storage, PathBuf::from(blobs_dir), blob_max_bytes)
    }

    #[uniffi::constructor]
    pub fn open_in_memory(blobs_dir: String) -> Result<Arc<Self>, FfiError> {
        let storage = Storage::open_in_memory()?;
        Self::from_storage(storage, PathBuf::from(blobs_dir), 128 * 1024 * 1024)
    }

    pub fn cold_start_snapshot(&self, recent_limit: u32) -> Result<FfiColdStartSnapshot, FfiError> {
        let last_open_item_id = self.storage.get_sync_state(SYNC_STATE_LAST_OPEN_ITEM)?;
        let last_open_item = match last_open_item_id.as_deref() {
            Some(id) => self
                .storage
                .get_item_detail(id)?
                .map(|d| self.to_ffi_detail_snapshot(d))
                .transpose()?,
            None => None,
        };
        let raw_items = self.storage.list_items(&ItemFilter {
            include_deleted: false,
            limit: recent_limit.max(1) as usize,
            offset: 0,
            ..Default::default()
        })?;
        let mut recent_items = Vec::with_capacity(raw_items.len());
        for item in raw_items {
            recent_items.push(self.to_ffi_item(item)?);
        }
        let folders = self
            .storage
            .list_folders(None, false)?
            .into_iter()
            .map(Into::into)
            .collect();
        let tags = self
            .storage
            .list_tags(None, false)?
            .into_iter()
            .map(Into::into)
            .collect();
        let theme = self.resolve_active_theme()?;
        let keymap_mode = self.resolve_keymap_mode()?;
        let vault_configured = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .is_some()
            && self
                .storage
                .get_sync_state(SYNC_STATE_VAULT_CHECK)?
                .is_some();
        let vault_unlocked = self.vault_vmk.lock().expect("vmk lock").is_some();
        let pin_configured = self
            .storage
            .get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?
            .is_some();
        let outbox_pending = self.storage.count_outbox_pending()? as u64;
        let last_synced_seq = self.storage.last_synced_seq()?;

        Ok(FfiColdStartSnapshot {
            last_open_item_id,
            last_open_item,
            recent_items,
            folders,
            tags,
            theme,
            keymap_mode,
            vault_configured,
            vault_unlocked,
            pin_configured,
            outbox_pending,
            last_synced_seq,
        })
    }

    pub fn set_last_open_item_id(&self, item_id: Option<String>) -> Result<(), FfiError> {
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

    pub fn create_folder(
        &self,
        name: String,
        parent_id: Option<String>,
        is_vault: bool,
    ) -> Result<FfiFolder, FfiError> {
        let ts = now_ms();
        let id = new_uuid()?;
        let created = self.storage.create_folder(
            FolderCreate {
                id: Some(id),
                parent_id: parent_id.map(Some),
                name,
                icon: None,
                sort_order: Some(0),
                is_vault: Some(is_vault),
                ai_index_policy: None,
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
        Ok(created.into())
    }

    pub fn update_folder(&self, id: String, patch: FfiFolderPatch) -> Result<FfiFolder, FfiError> {
        if patch.clear_parent && patch.parent_id.is_some() {
            return Err(FfiError::InvalidInput {
                message: "clear_parent and parent_id cannot both be set".to_string(),
            });
        }
        if patch.clear_icon && patch.icon.is_some() {
            return Err(FfiError::InvalidInput {
                message: "clear_icon and icon cannot both be set".to_string(),
            });
        }
        if !patch.clear_parent
            && let Some(ref pid) = patch.parent_id
        {
            self.ensure_folder_move_preserves_vault_isolation(&id, pid)?;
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
            &id,
            FolderPatch {
                parent_id,
                name: patch.name,
                icon,
                sort_order: patch.sort_order,
                is_vault: None,
                ai_index_policy: patch.ai_index_policy.map(Into::into),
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
        Ok(updated.into())
    }

    pub fn list_folders(
        &self,
        parent_id: Option<String>,
        include_deleted: bool,
    ) -> Result<Vec<FfiFolder>, FfiError> {
        Ok(self
            .storage
            .list_folders(parent_id.as_deref(), include_deleted)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn delete_folder(&self, id: String, permanent: bool) -> Result<(), FfiError> {
        let existing = self.storage.get_folder(&id)?;
        let ts = now_ms();
        self.storage.delete_folder(&id, permanent, ts)?;
        if let Some(_folder) = existing {
            self.enqueue_entity_mutation(
                SyncEntityType::Folder,
                id,
                SyncOp::Delete,
                Some(permanent),
                None,
                ts,
            )?;
        }
        Ok(())
    }

    pub fn create_tag(&self, name: String, color: Option<String>) -> Result<FfiTag, FfiError> {
        let ts = now_ms();
        let created = self.storage.create_tag(None, &name, color.as_deref(), ts)?;
        self.enqueue_entity_mutation(
            SyncEntityType::Tag,
            created.id.clone(),
            SyncOp::Upsert,
            None,
            Some(serde_json::to_value(&created)?),
            ts,
        )?;
        Ok(created.into())
    }

    pub fn list_tags(
        &self,
        query: Option<String>,
        include_deleted: bool,
    ) -> Result<Vec<FfiTag>, FfiError> {
        Ok(self
            .storage
            .list_tags(query.as_deref(), include_deleted)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn delete_tag(&self, id: String, permanent: bool) -> Result<(), FfiError> {
        let ts = now_ms();
        self.storage.delete_tag(&id, permanent, ts)?;
        self.enqueue_entity_mutation(
            SyncEntityType::Tag,
            id,
            SyncOp::Delete,
            Some(permanent),
            None,
            ts,
        )?;
        Ok(())
    }

    pub fn create_item(
        &self,
        input: FfiItemCreate,
        actor: String,
    ) -> Result<FfiItemDetail, FfiError> {
        self.create_item_inner(input, None, None, actor)
    }

    pub fn create_item_with_blob(
        &self,
        input: FfiItemCreate,
        blob_sha256: Option<String>,
        mime_type: Option<String>,
        actor: String,
    ) -> Result<FfiItemDetail, FfiError> {
        self.create_item_inner(input, blob_sha256, mime_type, actor)
    }

    pub fn register_local_blob(
        &self,
        mime_type: String,
        bytes: Vec<u8>,
        pinned: bool,
    ) -> Result<String, FfiError> {
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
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
            let _ = guard.put(&self.storage, Some(&sha), &bytes, pinned, ts)?;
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

    pub fn get_item(&self, id: String) -> Result<Option<FfiItemDetail>, FfiError> {
        let Some(detail) = self.storage.get_item_detail(&id)? else {
            return Ok(None);
        };
        Ok(Some(self.to_ffi_detail(detail)?))
    }

    pub fn export_item(
        &self,
        item_id: String,
        format: FfiExportFormat,
    ) -> Result<FfiExportedItem, FfiError> {
        let detail = self
            .storage
            .get_item_detail(&item_id)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item not found: {item_id}"),
            })?;
        if detail.item.deleted_at.is_some() {
            return Err(FfiError::NotFound {
                message: format!("item not found: {item_id}"),
            });
        }
        let in_vault = self.is_vault_folder(detail.item.folder_id.as_deref())?;
        let is_e2ee = detail.item.encryption_mode == EncryptionMode::E2eeV1;
        let vmk = {
            let guard = self.vault_vmk.lock().expect("vmk lock");
            guard.clone()
        };
        if (is_e2ee || in_vault) && vmk.is_none() {
            return Err(FfiError::VaultLocked {
                message: "vault must be unlocked before exporting an E2EE or vault item"
                    .to_string(),
            });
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
            FfiExportFormat::Markdown => {
                let resolved_body = if can_use_inline_body {
                    self.resolve_text_body(&detail.item, inline_body, vmk.as_ref())?
                } else {
                    None
                };
                let rendered =
                    render_markdown_export(&detail.item, &title, resolved_body.as_deref(), &tags);
                let filename = sanitize_export_filename(&title, &detail.item.id, "md");
                Ok(FfiExportedItem {
                    filename,
                    mime_type: "text/markdown".to_string(),
                    bytes: rendered.clone().into_bytes(),
                    text_preview: Some(rendered),
                })
            }
            FfiExportFormat::Raw => {
                let ext = extension_for_item(detail.item.kind, &effective_mime);
                let filename = sanitize_export_filename(&title, &detail.item.id, ext);
                let (bytes, text_preview) = if let Some(text) =
                    inline_body.filter(|_| can_use_inline_body)
                {
                    (text.clone().into_bytes(), Some(text))
                } else if let Some(sha) = detail.item.blob_sha256.as_deref() {
                    let blob_bytes = self
                        .resolve_local_blob_bytes(&detail.item, sha, vmk.as_ref())?
                        .ok_or_else(|| FfiError::NotFound {
                            message: format!("blob not found in local cache: {sha}"),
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
                Ok(FfiExportedItem {
                    filename,
                    mime_type: effective_mime,
                    bytes,
                    text_preview,
                })
            }
            FfiExportFormat::Json => {
                let resolved_body =
                    self.resolve_text_body(&detail.item, inline_body, vmk.as_ref())?;
                let payload =
                    build_export_json_value(&detail.item, &title, resolved_body.as_deref(), &tags);
                let json_text = serde_json::to_string_pretty(&payload)?;
                let filename = sanitize_export_filename(&title, &detail.item.id, "json");
                Ok(FfiExportedItem {
                    filename,
                    mime_type: "application/json".to_string(),
                    bytes: json_text.clone().into_bytes(),
                    text_preview: Some(json_text),
                })
            }
        }
    }

    pub fn list_items(&self, filter: FfiItemFilter) -> Result<Vec<FfiItem>, FfiError> {
        let _ = filter.archived;
        let items = self.storage.list_items(&ItemFilter {
            folder_id: filter.folder_id,
            kind: filter.kind.map(Into::into),
            pinned: filter.pinned_only.then_some(true),
            include_deleted: filter.include_deleted,
            limit: filter.limit as usize,
            offset: filter.offset as usize,
            ..Default::default()
        })?;
        items.into_iter().map(|i| self.to_ffi_item(i)).collect()
    }

    pub fn patch_item(
        &self,
        id: String,
        patch: FfiItemPatch,
        actor: String,
    ) -> Result<FfiItemDetail, FfiError> {
        let _ = patch.archived;
        if patch.clear_folder && patch.folder_id.is_some() {
            return Err(FfiError::InvalidInput {
                message: "clear_folder and folder_id cannot both be set".to_string(),
            });
        }
        let existing = self
            .storage
            .get_item_detail(&id)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item not found: {id}"),
            })?;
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
            return Err(FfiError::InvalidInput {
                message: "cannot move unencrypted blob-backed item into a vault folder".to_string(),
            });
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
                let dec = self.decrypt_for_ffi(&existing.item)?;
                if dec.locked {
                    return Err(FfiError::VaultLocked {
                        message: "vault must be unlocked to edit an E2EE item".to_string(),
                    });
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
                &id,
                item_patch,
                &actor,
                ts,
                VaultTransitionOptions {
                    vmk: &vmk,
                    key_id: DEFAULT_VAULT_KEY_ID,
                    client_mutation_id: &mutation_id,
                    fallback_base_revision: None,
                },
            )?
        } else {
            self.storage.patch_item(&id, item_patch, &actor, ts)?
        };

        self.sync_links_for_item(&updated.item)?;
        if let Some((plain_title, plain_content)) = plain_view {
            self.update_vault_index_for_detail(&updated, plain_title, plain_content)?;
        }
        if !transitioned_to_e2ee {
            self.enqueue_item_upsert(&updated, Some(existing.item.revision), ts)?;
        }
        self.to_ffi_detail(updated)
    }

    pub fn delete_item(&self, id: String, permanent: bool, actor: String) -> Result<(), FfiError> {
        let existing = self
            .storage
            .get_item(&id)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item not found: {id}"),
            })?;
        let ts = now_ms();
        self.storage.delete_item(&id, permanent, &actor, ts)?;
        {
            let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
            if let Some(idx) = idx_guard.as_mut() {
                idx.remove_item(&id)?;
            }
            self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
        }
        let mutation = PushMutation {
            client_mutation_id: new_uuid()?,
            entity_type: SyncEntityType::Item,
            entity_id: Some(id),
            op: SyncOp::Delete,
            base_revision: Some(existing.revision),
            permanent: Some(permanent),
            data: None,
            payload: None,
        };
        self.storage.enqueue_outbox(&mutation, ts)?;
        Ok(())
    }

    pub fn list_item_revisions(&self, item_id: String) -> Result<Vec<FfiItemRevision>, FfiError> {
        Ok(self
            .storage
            .list_item_revisions(&item_id)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn verify_local_revision_matches_item(
        &self,
        item_id: String,
        revision: u64,
    ) -> Result<bool, FfiError> {
        let existing = self
            .storage
            .get_item(&item_id)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item not found: {item_id}"),
            })?;
        let in_vault = self.is_vault_folder(existing.folder_id.as_deref())?;
        if (existing.encryption_mode == EncryptionMode::E2eeV1 || in_vault)
            && !self.is_vault_unlocked()
        {
            return Err(FfiError::VaultLocked {
                message: "vault must be unlocked before verifying an E2EE or vault item revision"
                    .to_string(),
            });
        }
        let Some(rev) = self.storage.get_item_revision(&item_id, revision)? else {
            return Ok(false);
        };
        if rev.revision != existing.revision
            || rev.encryption_mode != existing.encryption_mode
            || rev.kind != Some(existing.kind)
            || rev.blob_sha256 != existing.blob_sha256
        {
            return Ok(false);
        }
        if existing.encryption_mode == EncryptionMode::E2eeV1 {
            let existing_dec = self.decrypt_for_ffi(&existing)?;
            let mut candidate = existing.clone();
            candidate.title = rev.title;
            candidate.content_inline = rev.content_inline;
            candidate.encryption_mode = rev.encryption_mode;
            candidate.encryption_meta = rev.encryption_meta;
            let rev_dec = self.decrypt_for_ffi(&candidate)?;
            if existing_dec.locked || rev_dec.locked {
                return Err(FfiError::VaultLocked {
                    message:
                        "vault must be unlocked before verifying an E2EE or vault item revision"
                            .to_string(),
                });
            }
            return Ok(
                existing_dec.title == rev_dec.title && existing_dec.content == rev_dec.content
            );
        }
        Ok(rev.title == existing.title && rev.content_inline == existing.content_inline)
    }

    pub fn restore_item_revision(
        &self,
        item_id: String,
        revision: u64,
        actor: String,
    ) -> Result<FfiItemDetail, FfiError> {
        let existing = self
            .storage
            .get_item(&item_id)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item not found: {item_id}"),
            })?;
        let target_rev = self
            .storage
            .get_item_revision(&item_id, revision)?
            .ok_or_else(|| FfiError::NotFound {
                message: format!("item revision not found: {item_id}@{revision}"),
            })?;
        let in_vault = self.is_vault_folder(existing.folder_id.as_deref())?;
        let was_or_is_e2ee = existing.encryption_mode == EncryptionMode::E2eeV1
            || target_rev.encryption_mode == EncryptionMode::E2eeV1
            || in_vault;
        if was_or_is_e2ee && !self.is_vault_unlocked() {
            return Err(FfiError::VaultLocked {
                message: "vault must be unlocked before restoring an E2EE or vault item revision"
                    .to_string(),
            });
        }

        let ts = now_ms();
        let should_encrypt_plain_rev = (in_vault
            || existing.encryption_mode == EncryptionMode::E2eeV1)
            && target_rev.encryption_mode == EncryptionMode::None;
        if should_encrypt_plain_rev {
            if in_vault && target_rev.blob_sha256.is_some() {
                return Err(FfiError::InvalidInput {
                    message:
                        "cannot restore unencrypted blob-backed revision inside a vault folder"
                            .to_string(),
                });
            }
            let (ph, enc_content, meta_val) = self.encrypt_inline_fields(
                &item_id,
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
                        &item_id,
                        item_patch,
                        &actor,
                        ts,
                        VaultTransitionOptions {
                            vmk: &vmk,
                            key_id: DEFAULT_VAULT_KEY_ID,
                            client_mutation_id: &mutation_id,
                            fallback_base_revision: None,
                        },
                    )?
                } else {
                    self.storage.patch_item(&item_id, item_patch, &actor, ts)?
                }
            } else {
                let raw_restored = self
                    .storage
                    .restore_item_revision(&item_id, revision, &actor, ts)?;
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
                    &item_id,
                    item_patch,
                    &actor,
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
            return self.to_ffi_detail(restored);
        }

        if target_rev.encryption_mode == EncryptionMode::E2eeV1 {
            let mut candidate = existing.clone();
            candidate.title = target_rev.title.clone();
            candidate.content_inline = target_rev.content_inline.clone();
            candidate.encryption_mode = target_rev.encryption_mode;
            candidate.encryption_meta = target_rev.encryption_meta.clone();
            let _ = self.decrypt_for_ffi(&candidate)?;
        }

        let restored = self
            .storage
            .restore_item_revision(&item_id, revision, &actor, ts)?;
        self.sync_links_for_item(&restored.item)?;
        if restored.item.encryption_mode == EncryptionMode::E2eeV1 {
            let dec = self.decrypt_for_ffi(&restored.item)?;
            if !dec.locked {
                self.update_vault_index_for_detail(
                    &restored,
                    dec.title.unwrap_or_default(),
                    dec.content.unwrap_or(None),
                )?;
            }
        }
        self.enqueue_item_upsert(&restored, Some(existing.revision), ts)?;
        self.to_ffi_detail(restored)
    }

    pub fn get_backlinks(&self, item_id: String) -> Result<Vec<FfiItemLinkNeighbor>, FfiError> {
        Ok(self
            .storage
            .get_backlinks(&item_id)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn search(
        &self,
        query: String,
        kind: Option<FfiItemKind>,
        folder_id: Option<String>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<FfiSearchHit>, FfiError> {
        let kinds = kind.map(Into::into).into_iter().collect();
        let idx_guard = self.vault_index.lock().expect("vault idx lock");
        let res = self.storage.search_with_vault(
            &LocalSearchQuery {
                query,
                kinds,
                folder_id,
                tags: Vec::new(),
                date_field: DateFilterField::default(),
                date_from: None,
                date_to: None,
                limit: limit.max(1) as usize,
                offset: offset as usize,
            },
            idx_guard.as_ref(),
        )?;
        Ok(res.results.into_iter().map(Into::into).collect())
    }

    pub fn query_graph(
        &self,
        folder_id: Option<String>,
        include_vault: bool,
    ) -> Result<FfiGraphSnapshot, FfiError> {
        let vmk = if include_vault {
            self.vault_vmk.lock().expect("vmk lock").clone()
        } else {
            None
        };
        Ok(self
            .storage
            .query_graph_decrypted(folder_id.as_deref(), vmk.as_ref())?
            .into())
    }

    pub fn fetch_remote_graph(
        &self,
        folder_id: Option<String>,
    ) -> Result<FfiGraphSnapshot, FfiError> {
        let engine = self.build_sync_engine()?;
        let snapshot = self
            .runtime
            .block_on(engine.fetch_remote_graph(folder_id.as_deref()))?;
        Ok(snapshot.into())
    }

    pub fn remote_search(
        &self,
        query: String,
        mode: FfiRemoteSearchMode,
        folder_id: Option<String>,
        kind: Option<FfiItemKind>,
        limit: u32,
        offset: u32,
    ) -> Result<FfiRemoteSearchResult, FfiError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(FfiError::InvalidInput {
                message: "search query must not be empty".to_string(),
            });
        }
        let engine = self.build_sync_engine()?;
        let req = RemoteSearchRequest {
            query: trimmed.to_string(),
            mode: mode.into(),
            folder_id,
            kind: kind.map(Into::into),
            tags: Vec::new(),
            limit: limit.clamp(1, 100) as usize,
            offset: offset as usize,
        };
        let resp = self.runtime.block_on(engine.remote_search(&req))?;
        Ok(resp.into())
    }

    pub fn get_ai_index_status(&self, item_id: String) -> Result<FfiAiIndexStatusResult, FfiError> {
        self.ensure_item_not_vault(&item_id)?;
        let engine = self.build_sync_engine()?;
        let status = self
            .runtime
            .block_on(engine.get_ai_index_status(&item_id))?;
        Ok(status.into())
    }

    pub fn trigger_ai_reindex(&self, item_id: String) -> Result<FfiAiReindexResult, FfiError> {
        self.ensure_item_not_vault(&item_id)?;
        let engine = self.build_sync_engine()?;
        let res = self.runtime.block_on(engine.trigger_ai_reindex(&item_id))?;
        Ok(res.into())
    }

    pub fn setup_vault(&self, passphrase: String) -> Result<FfiVaultSetupResult, FfiError> {
        let has_salt = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .is_some();
        let has_check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .is_some();
        if has_salt || has_check {
            return Err(FfiError::Conflict {
                message: "vault is already configured".to_string(),
            });
        }
        let has_encrypted = !self
            .storage
            .list_items(&ItemFilter {
                encryption_mode: Some(EncryptionMode::E2eeV1),
                include_deleted: true,
                limit: 1,
                offset: 0,
                ..Default::default()
            })?
            .is_empty();
        if has_encrypted {
            return Err(FfiError::Conflict {
                message: "cannot initialize vault credentials when encrypted items already exist"
                    .to_string(),
            });
        }

        let bundle = setup_vault_credentials(&passphrase, KdfParams::interactive())?;
        let recovery_key_mnemonic = bundle.recovery_key.to_mnemonic()?;
        let recovery_key_base32 = bundle.recovery_key.to_base32_grouped();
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
        self.install_vault_index(Some(bundle.vmk))?;

        Ok(FfiVaultSetupResult {
            vault_kdf_salt: bundle.vault_kdf_salt,
            vault_key_check: bundle.vault_key_check,
            recovery_key_mnemonic,
            recovery_key_base32,
        })
    }

    pub fn import_vault_params(
        &self,
        vault_kdf_salt: String,
        vault_key_check: String,
    ) -> Result<(), FfiError> {
        let salt = vault_kdf_salt.trim();
        let check = vault_key_check.trim();
        if salt.is_empty() || check.is_empty() {
            return Err(FfiError::InvalidInput {
                message: "vault parameters must not be empty".to_string(),
            });
        }
        let existing_salt = self.storage.get_sync_state(SYNC_STATE_VAULT_SALT)?;
        let existing_check = self.storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?;
        let params_unchanged =
            existing_salt.as_deref() == Some(salt) && existing_check.as_deref() == Some(check);
        if !params_unchanged && (existing_salt.is_some() || existing_check.is_some()) {
            let has_encrypted = !self
                .storage
                .list_items(&ItemFilter {
                    encryption_mode: Some(EncryptionMode::E2eeV1),
                    include_deleted: true,
                    limit: 1,
                    offset: 0,
                    ..Default::default()
                })?
                .is_empty();
            if has_encrypted {
                return Err(FfiError::Conflict {
                    message: "cannot overwrite vault parameters when encrypted items already exist"
                        .to_string(),
                });
            }
        }
        if !params_unchanged {
            self.lock_vault();
        }
        let ts = now_ms();
        self.storage
            .set_sync_state(SYNC_STATE_VAULT_SALT, salt, ts)?;
        self.storage
            .set_sync_state(SYNC_STATE_VAULT_CHECK, check, ts)?;
        Ok(())
    }

    pub fn unlock_vault(&self, passphrase: String) -> Result<bool, FfiError> {
        let salt = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_SALT)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault is not configured".to_string(),
            })?;
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault key check is missing".to_string(),
            })?;
        let vmk = derive_vault_master_key(&passphrase, &salt)?;
        if !verify_vault_key_check(&vmk, &check)? {
            return Ok(false);
        }
        self.install_vault_index(Some(vmk))?;
        Ok(true)
    }

    pub fn unlock_vault_with_recovery_key(&self, recovery_input: String) -> Result<bool, FfiError> {
        let check = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_CHECK)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault is not configured".to_string(),
            })?;
        let wrapped = self
            .storage
            .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
            .ok_or_else(|| FfiError::VaultLocked {
                message: "vault recovery payload is missing".to_string(),
            })?;
        let rk = Self::parse_recovery_key(&recovery_input)?;
        let Ok(vmk) = unwrap_vmk_with_recovery_key(&rk, &wrapped) else {
            return Ok(false);
        };
        if !verify_vault_key_check(&vmk, &check)? {
            return Ok(false);
        }
        self.install_vault_index(Some(vmk))?;
        Ok(true)
    }

    pub fn recover_vault_with_recovery_key(
        &self,
        recovery_input: String,
        new_passphrase: String,
    ) -> Result<FfiVaultSetupResult, FfiError> {
        if new_passphrase.trim().is_empty() {
            return Err(FfiError::InvalidInput {
                message: "new vault passphrase must not be empty".to_string(),
            });
        }
        let old_vmk = self.unwrap_vmk_from_recovery_input(&recovery_input)?;
        let report = rotate_vault_local(
            &self.storage,
            &old_vmk,
            &new_passphrase,
            KdfParams::interactive(),
            "owner",
        )?;
        self.install_vault_index(Some(report.new_vmk))?;

        Ok(FfiVaultSetupResult {
            vault_kdf_salt: report.vault_kdf_salt,
            vault_key_check: report.vault_key_check,
            recovery_key_mnemonic: report.recovery_key_mnemonic,
            recovery_key_base32: report.recovery_key_base32,
        })
    }

    pub fn recover_vault_with_remote_sync(
        &self,
        recovery_input: String,
        new_passphrase: String,
        actor: String,
    ) -> Result<FfiVaultRotationResult, FfiError> {
        if new_passphrase.trim().is_empty() {
            return Err(FfiError::InvalidInput {
                message: "new vault passphrase must not be empty".to_string(),
            });
        }
        let engine = self.build_sync_engine()?;
        if engine
            .client()
            .bearer_token()
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
        {
            return Err(FfiError::Auth {
                message: "bearer token is required".to_string(),
            });
        }
        let old_vmk = self.unwrap_vmk_from_recovery_input(&recovery_input)?;
        match self.runtime.block_on(rotate_vault_with_remote_sync(
            &engine,
            &old_vmk,
            &new_passphrase,
            KdfParams::interactive(),
            &actor,
        )) {
            Ok(report) => {
                self.install_vault_index(Some(report.new_vmk.clone()))?;
                Ok(report.into())
            }
            Err(SyncError::IncompleteVaultRotation(info)) => {
                let _ = self.install_vault_index(Some(info.new_vmk.clone()));
                Ok(FfiVaultRotationResult::from(*info))
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                Err(err.into())
            }
        }
    }

    pub fn lock_vault(&self) {
        let mut vmk_guard = self.vault_vmk.lock().expect("vmk lock");
        *vmk_guard = None;
        let mut idx_guard = self.vault_index.lock().expect("vault idx lock");
        self.vault_index_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(idx) = idx_guard.take() {
            idx.lock();
        }
    }

    pub fn is_vault_unlocked(&self) -> bool {
        self.vault_vmk.lock().expect("vmk lock").is_some()
    }

    pub fn derive_vault_draft_key(&self) -> Result<Vec<u8>, FfiError> {
        let vmk_guard = self.vault_vmk.lock().expect("vmk lock");
        let vmk = vmk_guard.as_ref().ok_or_else(|| FfiError::VaultLocked {
            message: "vault is locked".to_string(),
        })?;
        let mut hasher = Sha256::new();
        hasher.update(b"typica:pending-draft-key:v1:");
        hasher.update(vmk.as_bytes());
        Ok(hasher.finalize().to_vec())
    }

    pub fn set_local_pin(&self, pin: String) -> Result<(), FfiError> {
        let phc = hash_pin(&pin)?;
        self.storage
            .set_sync_state(SYNC_STATE_LOCAL_PIN_HASH, &phc, now_ms())?;
        Ok(())
    }

    pub fn verify_local_pin(&self, pin: String) -> Result<bool, FfiError> {
        let phc = self
            .storage
            .get_sync_state(SYNC_STATE_LOCAL_PIN_HASH)?
            .ok_or_else(|| FfiError::NotFound {
                message: "local PIN is not configured".to_string(),
            })?;
        Ok(verify_pin(&pin, &phc)?)
    }

    pub fn configure_sync(&self, config: FfiSyncConfig) -> Result<(), FfiError> {
        let _ = url::Url::parse(&config.base_url).map_err(|e| FfiError::InvalidInput {
            message: e.to_string(),
        })?;
        *self.sync_config.lock().expect("sync config lock") = Some(config);
        Ok(())
    }

    pub fn pull_now(&self) -> Result<FfiSyncReport, FfiError> {
        let engine = self.build_sync_engine()?;
        let rep = match self.runtime.block_on(engine.pull_now()) {
            Ok(rep) => {
                if Self::pull_mutated_items_or_tags(&rep) {
                    self.refresh_vault_index_if_unlocked()?;
                }
                rep
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                return Err(err.into());
            }
        };
        Ok(FfiSyncReport {
            pulled_changes: rep.entries_applied as u64,
            pushed_acked: 0,
            pushed_rejected: 0,
            last_synced_seq: self.storage.last_synced_seq()?,
            outbox_pending: self.storage.count_outbox_pending()? as u64,
        })
    }

    pub fn push_now(&self) -> Result<FfiSyncReport, FfiError> {
        let engine = self.build_sync_engine()?;
        let rep = match self.runtime.block_on(engine.push_now()) {
            Ok(rep) => {
                if rep.applied_count > 0 || rep.conflict_count > 0 {
                    self.refresh_vault_index_if_unlocked()?;
                }
                rep
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                return Err(err.into());
            }
        };
        Ok(FfiSyncReport {
            pulled_changes: 0,
            pushed_acked: rep.applied_count as u64,
            pushed_rejected: rep.mutations_processed.saturating_sub(rep.applied_count) as u64,
            last_synced_seq: self.storage.last_synced_seq()?,
            outbox_pending: self.storage.count_outbox_pending()? as u64,
        })
    }

    pub fn sync_now(&self) -> Result<FfiSyncReport, FfiError> {
        let engine = self.build_sync_engine()?;
        let rep = match self.runtime.block_on(engine.sync_now()) {
            Ok(rep) => {
                let mutated = Self::pull_mutated_items_or_tags(&rep.initial_pull)
                    || rep.push.applied_count > 0
                    || rep.push.conflict_count > 0
                    || rep
                        .follow_up_pull
                        .as_ref()
                        .is_some_and(Self::pull_mutated_items_or_tags);
                if mutated {
                    self.refresh_vault_index_if_unlocked()?;
                }
                rep
            }
            Err(err) => {
                let _ = self.refresh_vault_index_if_unlocked();
                return Err(err.into());
            }
        };
        let pulled = rep.initial_pull.entries_applied
            + rep.follow_up_pull.as_ref().map_or(0, |p| p.entries_applied);
        Ok(FfiSyncReport {
            pulled_changes: pulled as u64,
            pushed_acked: rep.push.applied_count as u64,
            pushed_rejected: rep
                .push
                .mutations_processed
                .saturating_sub(rep.push.applied_count) as u64,
            last_synced_seq: self.storage.last_synced_seq()?,
            outbox_pending: self.storage.count_outbox_pending()? as u64,
        })
    }

    pub fn upload_blob(&self, sha256: String) -> Result<(), FfiError> {
        Self::ensure_valid_sha256(&sha256)?;
        let engine = self.build_sync_engine()?;
        let bytes = {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            guard.get(&self.storage, &sha256, now_ms())?
        }
        .ok_or_else(|| FfiError::NotFound {
            message: format!("blob not found in local cache: {sha256}"),
        })?;
        let meta = self.storage.get_blob_meta(&sha256)?;
        let mime_type = meta
            .as_ref()
            .map_or("application/octet-stream", |m| m.mime_type.as_str());
        let is_encrypted = meta.as_ref().is_some_and(|m| m.is_encrypted);
        let thumb_r2_key = meta.as_ref().and_then(|m| m.thumb_r2_key.as_deref());
        let _ = self.runtime.block_on(engine.upload_blob(
            &bytes,
            mime_type,
            is_encrypted,
            thumb_r2_key,
        ))?;
        Ok(())
    }

    pub fn fetch_blob(&self, sha256: String, pinned: bool) -> Result<Vec<u8>, FfiError> {
        Self::ensure_valid_sha256(&sha256)?;
        let ts = now_ms();
        {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            if let Some(cached) = guard.get(&self.storage, &sha256, ts)? {
                if pinned {
                    let _ = guard.pin(&self.storage, &sha256, true)?;
                }
                if self.storage.get_blob_meta(&sha256)?.is_none() {
                    self.storage.upsert_blob_meta(&BlobMeta {
                        sha256: sha256.clone(),
                        r2_key: BlobMeta::r2_key_for_sha256(&sha256)?,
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

        let engine = self.build_sync_engine()?;
        let downloaded = self
            .runtime
            .block_on(engine.client().download_blob(&sha256))?;
        if (downloaded.bytes.len() as u64) <= self.blob_max_bytes {
            let guard = self.blob_cache.lock().expect("blob cache lock");
            let _ = guard.put(&self.storage, Some(&sha256), &downloaded.bytes, pinned, ts)?;
        }
        let existing_meta = self.storage.get_blob_meta(&sha256)?;
        self.storage.upsert_blob_meta(&BlobMeta {
            sha256: sha256.clone(),
            r2_key: existing_meta
                .as_ref()
                .map(|m| m.r2_key.clone())
                .unwrap_or(BlobMeta::r2_key_for_sha256(&sha256)?),
            mime_type: downloaded.content_type,
            byte_size: downloaded.bytes.len() as u64,
            is_encrypted: existing_meta.as_ref().is_some_and(|m| m.is_encrypted),
            thumb_r2_key: existing_meta.and_then(|m| m.thumb_r2_key),
            created_at: ts,
        })?;
        Ok(downloaded.bytes)
    }

    pub fn upload_blob_thumbnail(
        &self,
        sha256: String,
        bytes: Vec<u8>,
        mime_type: String,
    ) -> Result<(), FfiError> {
        Self::ensure_valid_sha256(&sha256)?;
        if bytes.is_empty() {
            return Err(FfiError::InvalidInput {
                message: "thumbnail payload must not be empty".to_string(),
            });
        }
        if self.storage.is_blob_encrypted(&sha256)? {
            return Err(FfiError::InvalidInput {
                message: "cannot upload unencrypted thumbnail for encrypted (e2ee_v1) blob"
                    .to_string(),
            });
        }
        let engine = self.build_sync_engine()?;
        let uploaded = self.runtime.block_on(
            engine
                .client()
                .upload_blob_thumbnail(&sha256, &bytes, &mime_type),
        )?;
        if let Some(mut meta) = self.storage.get_blob_meta(&sha256)? {
            meta.thumb_r2_key = Some(uploaded.thumb_r2_key);
            self.storage.upsert_blob_meta(&meta)?;
        }
        Ok(())
    }

    pub fn fetch_blob_thumbnail(&self, sha256: String) -> Result<Option<Vec<u8>>, FfiError> {
        Self::ensure_valid_sha256(&sha256)?;
        let engine = self.build_sync_engine()?;
        let downloaded = self
            .runtime
            .block_on(engine.client().fetch_blob_thumbnail(&sha256))?;
        Ok(downloaded.map(|d| d.bytes))
    }

    pub fn watch_sync_once(
        &self,
        max_events: Option<u64>,
        timeout_secs: Option<u64>,
        pull_only: bool,
    ) -> Result<FfiWatchReport, FfiError> {
        let engine = Arc::new(self.build_sync_engine()?);
        let initial_seq = self.storage.last_synced_seq()?;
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
        let mut last_refreshed_seq = initial_seq;
        let mut needs_refresh = false;
        let mut refresh_err: Option<FfiError> = None;

        let rep = {
            let mut try_refresh = || {
                needs_refresh = true;
                if refresh_err.is_none() {
                    match self.refresh_vault_index_if_unlocked() {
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
                .runtime
                .block_on(
                    engine.watch_with_callback(options, shutdown_rx, |note| match note {
                        SyncNotification::DeltaSynced(delta) => {
                            if Self::pull_mutated_items_or_tags(delta) {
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
                    }),
                ) {
                Ok(rep) => rep,
                Err(err) => {
                    let _ = self.refresh_vault_index_if_unlocked();
                    return Err(err.into());
                }
            }
        };

        if let Some(err) = refresh_err {
            return Err(err);
        }
        if needs_refresh || self.storage.last_synced_seq()? != last_refreshed_seq {
            self.refresh_vault_index_if_unlocked()?;
        }

        let stop_reason = match rep.stop_reason {
            WatchStopReason::MaxEvents => "max_events".to_string(),
            WatchStopReason::Timeout => "timeout".to_string(),
            WatchStopReason::Shutdown => "shutdown".to_string(),
            WatchStopReason::Completed => "completed".to_string(),
        };

        Ok(FfiWatchReport {
            events_received: rep.events_received as u64,
            pulls_run: rep.deltas_pulled as u64,
            pushes_run,
            reconnects: u64::from(rep.reconnect_count),
            last_synced_seq: self.storage.last_synced_seq()?,
            stop_reason,
        })
    }

    pub fn outbox_pending_count(&self) -> Result<u64, FfiError> {
        Ok(self.storage.count_outbox_pending()? as u64)
    }

    pub fn put_cached_blob(
        &self,
        expected_sha256: String,
        bytes: Vec<u8>,
        pinned: bool,
    ) -> Result<(), FfiError> {
        let guard = self.blob_cache.lock().expect("blob cache lock");
        let _ = guard.put(
            &self.storage,
            Some(&expected_sha256),
            &bytes,
            pinned,
            now_ms(),
        )?;
        Ok(())
    }

    pub fn get_cached_blob(&self, sha256: String) -> Result<Option<Vec<u8>>, FfiError> {
        let guard = self.blob_cache.lock().expect("blob cache lock");
        Ok(guard.get(&self.storage, &sha256, now_ms())?)
    }

    pub fn get_config(&self, key: String) -> Result<Option<String>, FfiError> {
        Ok(self
            .storage
            .get_config(&key)?
            .map(|entry| serde_json::to_string(&entry.value))
            .transpose()?)
    }

    pub fn set_config(
        &self,
        key: String,
        value_json: String,
        base_revision: Option<u64>,
    ) -> Result<u64, FfiError> {
        let parsed: Value = serde_json::from_str(&value_json)?;
        let entry = self.set_local_config_value(&key, parsed, base_revision)?;
        Ok(entry.revision)
    }

    pub fn get_cached_config(&self, key: String) -> Result<Option<FfiConfigEntry>, FfiError> {
        let trimmed = key.trim();
        if trimmed.is_empty() || trimmed.len() > 128 {
            return Err(FfiError::InvalidInput {
                message: "config key must be between 1 and 128 characters".to_string(),
            });
        }
        self.storage
            .get_config(trimmed)?
            .map(TryInto::try_into)
            .transpose()
            .map_err(Into::into)
    }

    pub fn list_cached_configs(
        &self,
        prefix: Option<String>,
    ) -> Result<Vec<FfiConfigEntry>, FfiError> {
        self.storage
            .list_configs(prefix.as_deref())?
            .into_iter()
            .map(TryInto::try_into)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn get_cached_ai_global_enabled(&self) -> Result<FfiAiGlobalPolicy, FfiError> {
        let entry = self.storage.get_config(AI_GLOBAL_ENABLED_KEY)?;
        Ok(AiGlobalPolicy::from_config_entry(entry.as_ref()).into())
    }

    pub fn set_local_ai_global_enabled(
        &self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<FfiAiGlobalPolicy, FfiError> {
        let entry = self.set_local_config_value(
            AI_GLOBAL_ENABLED_KEY,
            Value::Bool(enabled),
            base_revision,
        )?;
        Ok(AiGlobalPolicy::from_config_entry(Some(&entry)).into())
    }

    pub fn get_remote_config(&self, key: String) -> Result<Option<FfiConfigEntry>, FfiError> {
        let engine = self.build_sync_engine()?;
        let entry = self.runtime.block_on(engine.get_remote_config(&key))?;
        entry.map(TryInto::try_into).transpose().map_err(Into::into)
    }

    pub fn put_remote_config(
        &self,
        key: String,
        value_json: String,
        base_revision: Option<u64>,
    ) -> Result<FfiConfigEntry, FfiError> {
        let engine = self.build_sync_engine()?;
        let entry =
            self.runtime
                .block_on(engine.put_remote_config(&key, &value_json, base_revision))?;
        entry.try_into().map_err(Into::into)
    }

    pub fn get_ai_global_enabled(&self) -> Result<FfiAiGlobalPolicy, FfiError> {
        let engine = self.build_sync_engine()?;
        let policy = self.runtime.block_on(engine.get_ai_global_enabled())?;
        Ok(policy.into())
    }

    pub fn set_ai_global_enabled(
        &self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<FfiAiGlobalPolicy, FfiError> {
        let engine = self.build_sync_engine()?;
        let policy = self
            .runtime
            .block_on(engine.set_ai_global_enabled(enabled, base_revision))?;
        Ok(policy.into())
    }
}

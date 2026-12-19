use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use typica_crypto::{
    DecryptedItemData, RecoveryKey, VaultMasterKey, derive_vault_master_key, encrypt_inline_item,
    unwrap_vmk_with_recovery_key, verify_vault_key_check,
};
use typica_formats::extract_links_from_text;
use typica_model::{
    ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Item, ItemDetail, ItemKind, ItemLink, ModelError,
    PushMutation, SyncEntityType, SyncOp,
};
use typica_storage::{ItemFilter, Storage, VaultSearchIndex};

pub const SYNC_STATE_VAULT_SALT: &str = "vault_kdf_salt";
pub const SYNC_STATE_VAULT_CHECK: &str = "vault_key_check";
pub const SYNC_STATE_VAULT_WRAPPED_RECOVERY: &str = "vault_wrapped_vmk_by_recovery";
pub const SYNC_STATE_LOCAL_PIN_HASH: &str = "local_pin_hash";
pub const SYNC_STATE_DEFAULT_KEY_ID: &str = "vk_1";

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    VaultLocked(String),
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Http(String),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("{0}")]
    Storage(typica_storage::StorageError),
    #[error(transparent)]
    Crypto(#[from] typica_crypto::CryptoError),
    #[error(transparent)]
    Format(#[from] typica_formats::FormatError),
    #[error("{0}")]
    Sync(typica_sync::SyncError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
}

impl From<typica_sync::SyncError> for CliError {
    fn from(err: typica_sync::SyncError) -> Self {
        let message = err.to_string();
        match err {
            typica_sync::SyncError::Unauthorized { .. }
            | typica_sync::SyncError::ScopeForbidden { .. }
            | typica_sync::SyncError::HttpStatus {
                status: 401 | 403, ..
            } => Self::Auth(message),
            typica_sync::SyncError::ConfigConflict { .. }
            | typica_sync::SyncError::HttpStatus { status: 409, .. }
            | typica_sync::SyncError::VaultConflict(_)
            | typica_sync::SyncError::IncompleteVaultRotation(_) => Self::Conflict(message),
            typica_sync::SyncError::VaultParamsMismatch(_) => Self::Conflict(
                "remote vault parameters do not match local vault credentials; run `typica auth vault-sync` and `typica sync` before rotating"
                    .to_string(),
            ),
            typica_sync::SyncError::Crypto(err) => Self::Crypto(err),
            typica_sync::SyncError::HttpStatus { status: 404, .. } => Self::NotFound(message),
            typica_sync::SyncError::InvalidRequest(_)
            | typica_sync::SyncError::InvalidRange(_)
            | typica_sync::SyncError::VaultForbidden(_) => Self::InvalidInput(message),
            other => Self::Sync(other),
        }
    }
}

impl From<typica_storage::StorageError> for CliError {
    fn from(err: typica_storage::StorageError) -> Self {
        match err {
            typica_storage::StorageError::Unauthorized(msg) => Self::Auth(msg),
            typica_storage::StorageError::Conflict(msg) => Self::Conflict(msg),
            other => Self::Storage(other),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SavedConfig {
    pub server_url: Option<String>,
    pub token: Option<String>,
    pub token_id: Option<String>,
    pub username: Option<String>,
    pub device_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedPaths {
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
    pub db_path: PathBuf,
    pub blobs_dir: PathBuf,
}

pub fn resolve_paths(
    config_dir: Option<PathBuf>,
    db_path: Option<PathBuf>,
    blobs_dir: Option<PathBuf>,
) -> ResolvedPaths {
    let base_config = config_dir.unwrap_or_else(|| {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            PathBuf::from(xdg).join("typica")
        } else if let Some(home) = std::env::var_os("HOME") {
            PathBuf::from(home).join(".config").join("typica")
        } else {
            PathBuf::from(".typica")
        }
    });
    let resolved_db = db_path.unwrap_or_else(|| base_config.join("typica.db"));
    let resolved_blobs = blobs_dir.unwrap_or_else(|| base_config.join("blobs"));
    let config_file = base_config.join("config.json");
    ResolvedPaths {
        config_dir: base_config,
        config_file,
        db_path: resolved_db,
        blobs_dir: resolved_blobs,
    }
}

pub fn ensure_parent_dir(path: &Path) -> Result<(), CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

pub fn load_config(path: &Path) -> Result<SavedConfig, CliError> {
    if !path.exists() {
        return Ok(SavedConfig::default());
    }
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(SavedConfig::default());
    }
    Ok(serde_json::from_str(&raw)?)
}

pub fn save_config(path: &Path, cfg: &SavedConfig) -> Result<(), CliError> {
    ensure_parent_dir(path)?;
    let encoded = serde_json::to_string_pretty(cfg)?;
    fs::write(path, encoded)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_uuid() -> Result<String, CliError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| CliError::InvalidInput(e.to_string()))?;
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

pub fn parse_item_kind(raw: &str) -> Result<ItemKind, CliError> {
    serde_json::from_value(Value::String(raw.trim().to_ascii_lowercase()))
        .map_err(|_| CliError::InvalidInput(format!("unsupported item kind: {raw}")))
}

pub struct DecryptedItemView {
    pub title: String,
    pub content_inline: Option<String>,
}

pub fn decrypt_item_fields(
    storage: &Storage,
    vmk: Option<&VaultMasterKey>,
    item: &Item,
    allowed_folders: Option<&HashSet<String>>,
) -> Result<DecryptedItemView, CliError> {
    if item.encryption_mode != EncryptionMode::E2eeV1 {
        return Ok(DecryptedItemView {
            title: item.title.clone(),
            content_inline: item.content_inline.clone(),
        });
    }
    let Some(master_key) = vmk else {
        return Err(CliError::VaultLocked(
            "vault is locked: E2EE item cannot be accessed without explicit unlock".to_string(),
        ));
    };
    let dec = storage.decrypt_e2ee_inline_item(master_key, item, allowed_folders)?;
    Ok(DecryptedItemView {
        title: dec.title,
        content_inline: dec.content_inline,
    })
}

pub fn encrypt_item_fields(
    vmk: &VaultMasterKey,
    item_id: &str,
    title: &str,
    content_inline: Option<&str>,
) -> Result<(String, Option<String>, Value), CliError> {
    let enc = encrypt_inline_item(
        vmk,
        SYNC_STATE_DEFAULT_KEY_ID,
        item_id,
        title,
        content_inline,
    )?;
    let meta_val = serde_json::to_value(&enc.encryption_meta)?;
    Ok((
        ENCRYPTED_TITLE_PLACEHOLDER.to_string(),
        enc.content_inline,
        meta_val,
    ))
}

pub fn into_decrypted_data(title: String, content_inline: Option<String>) -> DecryptedItemData {
    DecryptedItemData {
        title,
        content_inline,
    }
}

pub fn parse_recovery_key(raw: &str) -> Result<(RecoveryKey, &'static str), CliError> {
    let trimmed = raw.trim();
    let word_count = trimmed.split_whitespace().count();
    if word_count > 1 {
        let key = RecoveryKey::from_mnemonic(trimmed)?;
        Ok((key, "mnemonic"))
    } else {
        let key = RecoveryKey::from_base32(trimmed)?;
        Ok((key, "base32"))
    }
}

pub fn unlock_vmk_with_passphrase(
    storage: &Storage,
    passphrase: &str,
) -> Result<VaultMasterKey, CliError> {
    let salt = storage
        .get_sync_state(SYNC_STATE_VAULT_SALT)?
        .ok_or_else(|| CliError::VaultLocked("vault is not configured locally".to_string()))?;
    let check = storage
        .get_sync_state(SYNC_STATE_VAULT_CHECK)?
        .ok_or_else(|| CliError::VaultLocked("vault key check is missing".to_string()))?;
    let vmk = derive_vault_master_key(passphrase, &salt)?;
    if !verify_vault_key_check(&vmk, &check)? {
        return Err(CliError::Auth("invalid vault passphrase".to_string()));
    }
    Ok(vmk)
}

pub fn unlock_vmk_with_recovery_key(
    storage: &Storage,
    raw_recovery_key: &str,
) -> Result<(VaultMasterKey, &'static str), CliError> {
    let (recovery_key, format) = parse_recovery_key(raw_recovery_key)?;
    let check = storage
        .get_sync_state(SYNC_STATE_VAULT_CHECK)?
        .ok_or_else(|| CliError::VaultLocked("vault key check is missing".to_string()))?;
    let wrapped = storage
        .get_sync_state(SYNC_STATE_VAULT_WRAPPED_RECOVERY)?
        .ok_or_else(|| {
            CliError::VaultLocked("vault wrapped recovery key is missing locally".to_string())
        })?;
    let vmk = unwrap_vmk_with_recovery_key(&recovery_key, &wrapped)
        .map_err(|_| CliError::Auth("invalid vault recovery key".to_string()))?;
    if !verify_vault_key_check(&vmk, &check)? {
        return Err(CliError::Auth("invalid vault recovery key".to_string()));
    }
    Ok((vmk, format))
}

pub fn unlock_vmk_with_credentials(
    storage: &Storage,
    passphrase: Option<&str>,
    recovery_key: Option<&str>,
) -> Result<VaultMasterKey, CliError> {
    match (passphrase, recovery_key) {
        (Some(_), Some(_)) => Err(CliError::Auth(
            "specify only one of --vault-passphrase or --recovery-key".to_string(),
        )),
        (Some(pass), None) => unlock_vmk_with_passphrase(storage, pass),
        (None, Some(rec)) => unlock_vmk_with_recovery_key(storage, rec).map(|(vmk, _)| vmk),
        (None, None) => Err(CliError::Auth(
            "vault unlock requires --vault-passphrase, --vault-passphrase-file, TYPICA_VAULT_PASSPHRASE, or --recovery-key"
                .to_string(),
        )),
    }
}

pub fn unlock_vault_context(
    storage: &Storage,
    passphrase: &str,
) -> Result<(VaultMasterKey, VaultSearchIndex), CliError> {
    unlock_vault_context_in_scope(storage, passphrase, None)
}

pub fn unlock_vault_context_in_scope(
    storage: &Storage,
    passphrase: &str,
    allowed_folders: Option<&HashSet<String>>,
) -> Result<(VaultMasterKey, VaultSearchIndex), CliError> {
    unlock_vault_context_with_credentials(storage, Some(passphrase), None, allowed_folders)
}

pub fn unlock_vault_context_with_credentials(
    storage: &Storage,
    passphrase: Option<&str>,
    recovery_key: Option<&str>,
    allowed_folders: Option<&HashSet<String>>,
) -> Result<(VaultMasterKey, VaultSearchIndex), CliError> {
    let vmk = unlock_vmk_with_credentials(storage, passphrase, recovery_key)?;
    let index = VaultSearchIndex::unlock_from_storage_in_scope(storage, &vmk, allowed_folders)?;
    Ok((vmk, index))
}

pub fn list_all_items(storage: &Storage, mut filter: ItemFilter) -> Result<Vec<Item>, CliError> {
    const PAGE_SIZE: usize = 200;
    let mut all = Vec::new();
    let mut offset = 0usize;
    loop {
        filter.limit = PAGE_SIZE;
        filter.offset = offset;
        let page = storage.list_items(&filter)?;
        let count = page.len();
        all.extend(page);
        if count < PAGE_SIZE {
            break;
        }
        offset += count;
    }
    Ok(all)
}

pub fn is_vault_folder(storage: &Storage, folder_id: Option<&str>) -> Result<bool, CliError> {
    Ok(storage.is_vault_folder(folder_id)?)
}

pub fn sync_links_for_item(
    storage: &Storage,
    item: &Item,
    content_override: Option<&str>,
) -> Result<(), CliError> {
    if item.encryption_mode == EncryptionMode::E2eeV1 {
        storage.set_item_links(&item.id, &[])?;
        for bl in storage.get_backlinks(&item.id)? {
            let _ = storage.delete_item_link(&bl.source_item_id, &item.id, bl.link_type)?;
        }
        return Ok(());
    }
    let text = content_override
        .or(item.content_inline.as_deref())
        .unwrap_or("");
    let extracted = extract_links_from_text(text);
    if extracted.is_empty() {
        storage.set_item_links(&item.id, &[])?;
        return Ok(());
    }
    let all_items = list_all_items(storage, ItemFilter::default())?;
    let mut links = Vec::new();
    for ex in extracted {
        let target_norm = ex.target_id.trim();
        let target_item = all_items.iter().find(|candidate| {
            candidate.id != item.id
                && candidate.deleted_at.is_none()
                && candidate.encryption_mode != EncryptionMode::E2eeV1
                && (candidate.id == target_norm
                    || candidate.title.eq_ignore_ascii_case(target_norm))
        });
        if let Some(target) = target_item {
            links.push(ItemLink {
                source_item_id: item.id.clone(),
                target_item_id: target.id.clone(),
                link_type: ex.link_type,
                context_snippet: Some(ex.context_snippet),
            });
        }
    }
    storage.set_item_links(&item.id, &links)?;
    Ok(())
}

pub fn resolve_or_create_tag_ids(
    storage: &Storage,
    tag_names: &[String],
    ts: i64,
) -> Result<Vec<String>, CliError> {
    let mut ids = Vec::new();
    for raw in tag_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(existing) = storage.get_tag_by_name(trimmed)? {
            if !ids.contains(&existing.id) {
                ids.push(existing.id);
            }
        } else {
            let created = storage.create_tag(None, trimmed, None, ts)?;
            ids.push(created.id);
        }
    }
    Ok(ids)
}

pub fn enqueue_item_upsert(
    storage: &Storage,
    detail: &ItemDetail,
    base_revision: Option<u64>,
    ts: i64,
) -> Result<(), CliError> {
    enqueue_item_upsert_clearing_deleted(storage, detail, base_revision, false, ts)
}

pub fn enqueue_item_upsert_clearing_deleted(
    storage: &Storage,
    detail: &ItemDetail,
    base_revision: Option<u64>,
    clear_deleted_at: bool,
    ts: i64,
) -> Result<(), CliError> {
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
    if item.deleted_at.is_some() || clear_deleted_at {
        data["deleted_at"] = json!(item.deleted_at);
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
    storage.enqueue_outbox(&mutation, ts)?;
    Ok(())
}

pub fn enqueue_outbox_mutation(
    storage: &Storage,
    entity_type: SyncEntityType,
    entity_id: &str,
    op: SyncOp,
    permanent: Option<bool>,
    data: Option<Value>,
    ts: i64,
) -> Result<(), CliError> {
    let mutation = PushMutation {
        client_mutation_id: new_uuid()?,
        entity_type,
        entity_id: Some(entity_id.to_string()),
        op,
        base_revision: None,
        permanent,
        data,
        payload: None,
    };
    storage.enqueue_outbox(&mutation, ts)?;
    Ok(())
}

pub fn ensure_folder_move_preserves_vault_isolation(
    storage: &Storage,
    folder_id: &str,
    new_parent_id: &str,
) -> Result<(), CliError> {
    let trimmed_parent = new_parent_id.trim();
    if trimmed_parent.is_empty() || trimmed_parent == folder_id {
        return Ok(());
    }
    if !storage.is_vault_folder(Some(trimmed_parent))?
        || storage.is_vault_folder(Some(folder_id))?
    {
        return Ok(());
    }
    let all_folders = storage.list_folders(None, true)?;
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
        let unencrypted = storage.list_items(&ItemFilter {
            folder_id: Some(fid),
            encryption_mode: Some(EncryptionMode::None),
            include_deleted: true,
            limit: 1,
            offset: 0,
            ..Default::default()
        })?;
        if !unencrypted.is_empty() {
            return Err(CliError::InvalidInput(
                "cannot move folder containing unencrypted items into a vault folder".to_string(),
            ));
        }
    }
    Ok(())
}

pub fn enqueue_item_delete(
    storage: &Storage,
    item_id: &str,
    base_revision: u64,
    permanent: bool,
    ts: i64,
) -> Result<(), CliError> {
    let mutation = PushMutation {
        client_mutation_id: new_uuid()?,
        entity_type: SyncEntityType::Item,
        entity_id: Some(item_id.to_string()),
        op: SyncOp::Delete,
        base_revision: Some(base_revision),
        permanent: Some(permanent),
        data: None,
        payload: None,
    };
    storage.enqueue_outbox(&mutation, ts)?;
    Ok(())
}

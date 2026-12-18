use crate::client::SyncHttpClient;
use crate::delta::current_epoch_ms;
use crate::engine::SyncEngine;
use crate::error::SyncError;
use serde_json::Value;
use typica_crypto::{
    EncryptionMeta, KdfParams, VaultMasterKey, VaultSetupBundle, decrypt_conflict_copy_inline_item,
    encrypt_inline_item, setup_vault_credentials, unwrap_dek, verify_vault_key_check, wrap_dek,
};
use typica_model::EncryptionMode;
use typica_storage::{ItemFilter, Storage};

pub const SYNC_STATE_VAULT_SALT: &str = "vault_kdf_salt";
pub const SYNC_STATE_VAULT_CHECK: &str = "vault_key_check";
pub const SYNC_STATE_VAULT_WRAPPED_RECOVERY: &str = "vault_wrapped_vmk_by_recovery";

use crate::types::{
    IncompleteVaultRotation, RekeyedRemoteRevision, RemoteVaultSetupRequest, VaultRotationReport,
};

struct PreparedVaultCredentials {
    bundle: VaultSetupBundle,
    recovery_key_mnemonic: String,
    recovery_key_base32: String,
}

fn ensure_client_authenticated(client: &SyncHttpClient) -> Result<(), SyncError> {
    if client
        .bearer_token()
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(SyncError::Unauthorized {
            status: 401,
            message: "bearer token is required".to_owned(),
        });
    }
    Ok(())
}

fn validate_new_passphrase(new_passphrase: &str) -> Result<(), SyncError> {
    if new_passphrase.trim().is_empty() {
        return Err(SyncError::InvalidRequest(
            "new vault passphrase must not be empty".to_owned(),
        ));
    }
    Ok(())
}

fn resolve_actor(actor: &str) -> &str {
    let trimmed = actor.trim();
    if trimmed.is_empty() { "owner" } else { trimmed }
}

fn prepare_vault_credentials(
    new_passphrase: &str,
    kdf_params: KdfParams,
) -> Result<PreparedVaultCredentials, SyncError> {
    let bundle = setup_vault_credentials(new_passphrase, kdf_params)?;
    let recovery_key_mnemonic = bundle.recovery_key.to_mnemonic()?;
    let recovery_key_base32 = bundle.recovery_key.to_base32_grouped();
    Ok(PreparedVaultCredentials {
        bundle,
        recovery_key_mnemonic,
        recovery_key_base32,
    })
}

fn commit_local_vault_rotation(
    storage: &Storage,
    old_vmk: &VaultMasterKey,
    prepared: &PreparedVaultCredentials,
    actor: &str,
) -> Result<usize, SyncError> {
    let rekeyed_items = storage.rotate_vault_key_and_credentials(
        old_vmk,
        &prepared.bundle.vmk,
        &[
            (
                SYNC_STATE_VAULT_SALT,
                prepared.bundle.vault_kdf_salt.as_str(),
            ),
            (
                SYNC_STATE_VAULT_CHECK,
                prepared.bundle.vault_key_check.as_str(),
            ),
            (
                SYNC_STATE_VAULT_WRAPPED_RECOVERY,
                prepared.bundle.wrapped_vmk_by_recovery.as_str(),
            ),
        ],
        resolve_actor(actor),
        current_epoch_ms(),
    )?;
    Ok(rekeyed_items)
}

fn list_all_e2ee_items(storage: &Storage) -> Result<Vec<typica_model::Item>, SyncError> {
    const PAGE_SIZE: usize = 200;
    let mut all = Vec::new();
    let mut offset = 0usize;
    loop {
        let page = storage.list_items(&ItemFilter {
            encryption_mode: Some(EncryptionMode::E2eeV1),
            include_deleted: true,
            limit: PAGE_SIZE,
            offset,
            ..Default::default()
        })?;
        let count = page.len();
        all.extend(page);
        if count < PAGE_SIZE {
            break;
        }
        offset += count;
    }
    Ok(all)
}

pub async fn verify_remote_vault_params_match_local(
    client: &SyncHttpClient,
    storage: &Storage,
    old_vmk: &VaultMasterKey,
) -> Result<(), SyncError> {
    ensure_client_authenticated(client)?;
    let params = client.get_vault_params().await?;
    if !params.configured {
        return Ok(());
    }
    let remote_salt = params.vault_kdf_salt.as_deref().ok_or_else(|| {
        SyncError::VaultConflict("remote vault parameters are missing vault_kdf_salt".to_owned())
    })?;
    let remote_check = params.vault_key_check.as_deref().ok_or_else(|| {
        SyncError::VaultConflict("remote vault parameters are missing vault_key_check".to_owned())
    })?;
    let local_salt = storage.get_sync_state(SYNC_STATE_VAULT_SALT)?;
    let local_check = storage.get_sync_state(SYNC_STATE_VAULT_CHECK)?;
    if local_salt.as_deref() != Some(remote_salt)
        || local_check.as_deref() != Some(remote_check)
        || !verify_vault_key_check(old_vmk, remote_check)?
    {
        return Err(SyncError::VaultParamsMismatch(
            "remote vault parameters do not match local vault credentials; sync vault parameters before rotating"
                .to_owned(),
        ));
    }
    Ok(())
}

pub async fn collect_rekeyed_remote_revisions(
    client: &SyncHttpClient,
    storage: &Storage,
    old_vmk: &VaultMasterKey,
    new_vmk: &VaultMasterKey,
) -> Result<Vec<RekeyedRemoteRevision>, SyncError> {
    ensure_client_authenticated(client)?;
    let e2ee_items = list_all_e2ee_items(storage)?;
    let mut rekeyed = Vec::new();
    for item in e2ee_items {
        let Some(payload) = client.fetch_item_revisions_json(&item.id).await? else {
            continue;
        };
        let revisions = payload
            .get("revisions")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SyncError::VaultConflict(format!(
                    "unexpected response from /v1/items/{}/revisions",
                    item.id
                ))
            })?;
        for rev in revisions {
            if rev.get("encryption_mode").and_then(Value::as_str) != Some("e2ee_v1") {
                continue;
            }
            let rev_id = rev
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    SyncError::VaultConflict(format!(
                        "remote encrypted revision for {} is missing id",
                        item.id
                    ))
                })?;
            let rev_item_id = rev.get("item_id").and_then(Value::as_str).ok_or_else(|| {
                SyncError::VaultConflict(format!(
                    "remote encrypted revision {rev_id} is missing item_id"
                ))
            })?;
            if rev_item_id != item.id {
                return Err(SyncError::VaultConflict(format!(
                    "remote encrypted revision {rev_id} item_id mismatch ({rev_item_id} != {})",
                    item.id
                )));
            }
            let rev_num = rev
                .get("revision")
                .and_then(Value::as_u64)
                .filter(|&n| n >= 1)
                .ok_or_else(|| {
                    SyncError::VaultConflict(format!(
                        "remote encrypted revision {rev_id} ({}) has invalid revision",
                        item.id
                    ))
                })?;
            let raw_meta = rev.get("encryption_meta").cloned().unwrap_or(Value::Null);
            let mut meta: EncryptionMeta = serde_json::from_value(raw_meta).map_err(|_| {
                SyncError::VaultConflict(format!(
                    "remote encrypted revision {rev_id} ({}) is missing valid encryption_meta",
                    item.id
                ))
            })?;
            if let Some(src) = meta.source_item_id.as_deref()
                && src != item.id
            {
                if rev.get("blob_sha256").and_then(Value::as_str).is_some() {
                    return Err(SyncError::VaultConflict(format!(
                        "remote blob-backed encrypted conflict revision {rev_id} ({}) cannot be rekeyed",
                        item.id
                    )));
                }
                let content_inline = rev.get("content_inline").and_then(Value::as_str);
                let decrypted = decrypt_conflict_copy_inline_item(
                    old_vmk,
                    &item.id,
                    src,
                    content_inline,
                    &meta,
                )
                .map_err(|_| {
                    SyncError::VaultConflict(format!(
                        "remote encrypted conflict revision {rev_id} ({}) cannot be decrypted with current vault key",
                        item.id
                    ))
                })?;
                let reencrypted = encrypt_inline_item(
                    new_vmk,
                    &meta.key_id,
                    &item.id,
                    &decrypted.title,
                    decrypted.content_inline.as_deref(),
                )?;
                let meta_json = serde_json::to_string(&reencrypted.encryption_meta)?;
                rekeyed.push(RekeyedRemoteRevision {
                    id: rev_id.to_owned(),
                    item_id: item.id.clone(),
                    revision: rev_num,
                    encryption_meta_json: meta_json,
                    content_inline: reencrypted.content_inline,
                });
            } else {
                let dek = unwrap_dek(old_vmk, &meta.wrapped_dek, &item.id).map_err(|_| {
                    SyncError::VaultConflict(format!(
                        "remote encrypted revision {rev_id} ({}) cannot be unwrapped with current vault key",
                        item.id
                    ))
                })?;
                meta.wrapped_dek = wrap_dek(new_vmk, &dek, &item.id)?;
                meta.source_item_id = None;
                let meta_json = serde_json::to_string(&meta)?;
                rekeyed.push(RekeyedRemoteRevision {
                    id: rev_id.to_owned(),
                    item_id: item.id.clone(),
                    revision: rev_num,
                    encryption_meta_json: meta_json,
                    content_inline: None,
                });
            }
        }
    }
    Ok(rekeyed)
}

pub fn rotate_vault_local(
    storage: &Storage,
    old_vmk: &VaultMasterKey,
    new_passphrase: &str,
    kdf_params: KdfParams,
    actor: &str,
) -> Result<VaultRotationReport, SyncError> {
    validate_new_passphrase(new_passphrase)?;
    storage.verify_vault_rekeyable(old_vmk)?;
    let prepared = prepare_vault_credentials(new_passphrase, kdf_params)?;
    let rekeyed_items = commit_local_vault_rotation(storage, old_vmk, &prepared, actor)?;
    Ok(VaultRotationReport {
        vault_kdf_salt: prepared.bundle.vault_kdf_salt,
        vault_key_check: prepared.bundle.vault_key_check,
        wrapped_vmk_by_recovery: prepared.bundle.wrapped_vmk_by_recovery,
        recovery_key_mnemonic: prepared.recovery_key_mnemonic,
        recovery_key_base32: prepared.recovery_key_base32,
        rekeyed_items,
        rekeyed_revisions_count: 0,
        synced_remote: false,
        pushed_acked: 0,
        new_vmk: prepared.bundle.vmk,
    })
}

pub async fn rotate_vault_with_remote_sync(
    engine: &SyncEngine,
    old_vmk: &VaultMasterKey,
    new_passphrase: &str,
    kdf_params: KdfParams,
    actor: &str,
) -> Result<VaultRotationReport, SyncError> {
    validate_new_passphrase(new_passphrase)?;
    ensure_client_authenticated(engine.client())?;

    let prev_vmk = engine.vault_master_key();
    let pre_res = async {
        verify_remote_vault_params_match_local(engine.client(), engine.storage(), old_vmk).await?;
        engine.set_vault_master_key(Some(old_vmk.clone()));
        let pre_sync = engine.sync_now().await?;
        let pre_pending = engine.storage().count_outbox_pending()?;
        if pre_sync.push.conflict_count > 0
            || pre_sync.push.failed_count > 0
            || pre_sync.push.retried_count > 0
            || pre_pending > 0
        {
            return Err(SyncError::VaultConflict(format!(
                "pre-rotation sync did not complete cleanly (conflicts: {}, failed: {}, retried: {}, pending_outbox: {}); resolve and sync before rotating",
                pre_sync.push.conflict_count,
                pre_sync.push.failed_count,
                pre_sync.push.retried_count,
                pre_pending
            )));
        }
        verify_remote_vault_params_match_local(engine.client(), engine.storage(), old_vmk).await?;
        engine.storage().verify_vault_rekeyable(old_vmk)?;

        let prepared = prepare_vault_credentials(new_passphrase, kdf_params)?;
        let rekeyed_revisions = collect_rekeyed_remote_revisions(
            engine.client(),
            engine.storage(),
            old_vmk,
            &prepared.bundle.vmk,
        )
        .await?;
        let collected_revisions_len = rekeyed_revisions.len();
        let setup_resp = engine
            .client()
            .put_vault_setup(&RemoteVaultSetupRequest {
                vault_kdf_salt: prepared.bundle.vault_kdf_salt.clone(),
                vault_key_check: prepared.bundle.vault_key_check.clone(),
                overwrite: Some(true),
                rekeyed_revisions,
            })
            .await?;
        let rekeyed_revisions_count = setup_resp
            .rekeyed_revisions
            .map(|c| c as usize)
            .unwrap_or(collected_revisions_len);
        Ok((prepared, rekeyed_revisions_count))
    }
    .await;

    let (prepared, rekeyed_revisions_count) = match pre_res {
        Ok(vals) => vals,
        Err(err) => {
            engine.set_vault_master_key(prev_vmk);
            return Err(err);
        }
    };

    let rekeyed_items =
        match commit_local_vault_rotation(engine.storage(), old_vmk, &prepared, actor) {
            Ok(count) => count,
            Err(err) => {
                engine.set_vault_master_key(prev_vmk);
                return Err(err);
            }
        };
    engine.set_vault_master_key(Some(prepared.bundle.vmk.clone()));

    match engine.push_now().await {
        Ok(push_rep) => {
            let post_pending = engine.storage().count_outbox_pending()?;
            if push_rep.conflict_count > 0
                || push_rep.failed_count > 0
                || push_rep.retried_count > 0
                || post_pending > 0
            {
                return Err(SyncError::IncompleteVaultRotation(Box::new(
                    IncompleteVaultRotation {
                        rekeyed_items,
                        rekeyed_revisions_count,
                        pending_outbox: post_pending,
                        applied_count: push_rep.applied_count,
                        conflict_count: push_rep.conflict_count,
                        failed_count: push_rep.failed_count,
                        retried_count: push_rep.retried_count,
                        vault_kdf_salt: prepared.bundle.vault_kdf_salt,
                        vault_key_check: prepared.bundle.vault_key_check,
                        wrapped_vmk_by_recovery: prepared.bundle.wrapped_vmk_by_recovery,
                        recovery_key_mnemonic: prepared.recovery_key_mnemonic,
                        recovery_key_base32: prepared.recovery_key_base32,
                        new_vmk: prepared.bundle.vmk,
                        cause: None,
                    },
                )));
            }
            Ok(VaultRotationReport {
                vault_kdf_salt: prepared.bundle.vault_kdf_salt,
                vault_key_check: prepared.bundle.vault_key_check,
                wrapped_vmk_by_recovery: prepared.bundle.wrapped_vmk_by_recovery,
                recovery_key_mnemonic: prepared.recovery_key_mnemonic,
                recovery_key_base32: prepared.recovery_key_base32,
                rekeyed_items,
                rekeyed_revisions_count,
                synced_remote: true,
                pushed_acked: push_rep.applied_count,
                new_vmk: prepared.bundle.vmk,
            })
        }
        Err(err) => {
            let post_pending = engine.storage().count_outbox_pending().unwrap_or(0);
            Err(SyncError::IncompleteVaultRotation(Box::new(
                IncompleteVaultRotation {
                    rekeyed_items,
                    rekeyed_revisions_count,
                    pending_outbox: post_pending,
                    applied_count: 0,
                    conflict_count: 0,
                    failed_count: 0,
                    retried_count: 0,
                    vault_kdf_salt: prepared.bundle.vault_kdf_salt,
                    vault_key_check: prepared.bundle.vault_key_check,
                    wrapped_vmk_by_recovery: prepared.bundle.wrapped_vmk_by_recovery,
                    recovery_key_mnemonic: prepared.recovery_key_mnemonic,
                    recovery_key_base32: prepared.recovery_key_base32,
                    new_vmk: prepared.bundle.vmk,
                    cause: Some(err.to_string()),
                },
            )))
        }
    }
}

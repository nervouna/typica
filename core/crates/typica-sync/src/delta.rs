use crate::client::SyncHttpClient;
use crate::config::DeltaPullConfig;
use crate::error::SyncError;
use crate::reconcile::{
    delete_folder_permanent_idempotent, delete_item_permanent_idempotent,
    delete_tag_permanent_idempotent, sync_valid_outgoing_links, upsert_folders_topological,
    upsert_item_detail_safely, upsert_tag_reconciled,
};
use crate::types::{DeltaPageStats, DeltaPullReport};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use typica_crypto::VaultMasterKey;
use typica_model::{BlobMeta, SyncDeltaResponse, SyncEntityType, SyncLogEntry, SyncOp};
use typica_storage::Storage;

pub fn apply_delta_page(
    storage: &Storage,
    delta: &SyncDeltaResponse,
    now_ms: i64,
) -> Result<DeltaPageStats, SyncError> {
    apply_delta_page_with_vmk(storage, delta, None, now_ms)
}

pub fn apply_delta_page_with_vmk(
    storage: &Storage,
    delta: &SyncDeltaResponse,
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
) -> Result<DeltaPageStats, SyncError> {
    for detail in &delta.entities.items {
        detail.item.validate_inline_size()?;
        if let Some(ref sha) = detail.item.blob_sha256 {
            BlobMeta::r2_key_for_sha256(sha)?;
        }
    }

    let current_seq = storage.last_synced_seq()?;
    let mut latest_by_entity: HashMap<(SyncEntityType, String), &SyncLogEntry> = HashMap::new();
    for entry in &delta.entries {
        latest_by_entity.insert((entry.entity_type, entry.entity_id.clone()), entry);
    }

    let hydrated_folders: HashSet<&str> = delta
        .entities
        .folders
        .iter()
        .map(|f| f.id.as_str())
        .collect();
    let hydrated_tags: HashSet<&str> = delta.entities.tags.iter().map(|t| t.id.as_str()).collect();
    let hydrated_items: HashSet<&str> = delta
        .entities
        .items
        .iter()
        .map(|i| i.item.id.as_str())
        .collect();
    let hydrated_configs: HashSet<&str> = delta
        .entities
        .config
        .iter()
        .map(|c| c.key.as_str())
        .collect();

    upsert_folders_topological(storage, &delta.entities.folders)?;
    for tag in &delta.entities.tags {
        upsert_tag_reconciled(storage, tag, now_ms)?;
    }
    for cfg in &delta.entities.config {
        storage.upsert_config_from_sync(cfg)?;
    }
    let mut upserted_items = Vec::with_capacity(delta.entities.items.len());
    for detail in &delta.entities.items {
        if upsert_item_detail_safely(storage, detail, now_ms)? {
            upserted_items.push(detail.clone());
        }
    }
    sync_valid_outgoing_links(storage, &upserted_items)?;
    if let Some(master_key) = vmk {
        for detail in &delta.entities.items {
            let _ = storage.rekey_verified_conflict_copy_at(master_key, &detail.item.id, now_ms)?;
        }
    }

    let mut stats = DeltaPageStats {
        since_seq: delta.since_seq,
        latest_seq: current_seq.max(delta.latest_seq),
        entries_applied: delta.entries.len(),
        items_upserted: delta.entities.items.len(),
        folders_upserted: delta.entities.folders.len(),
        tags_upserted: delta.entities.tags.len(),
        configs_upserted: delta.entities.config.len(),
        ..Default::default()
    };

    for ((entity_type, entity_id), entry) in latest_by_entity {
        if entry.op != SyncOp::Delete {
            continue;
        }
        match entity_type {
            SyncEntityType::Item => {
                if !hydrated_items.contains(entity_id.as_str())
                    && delete_item_permanent_idempotent(storage, &entity_id, now_ms)?
                {
                    stats.items_deleted += 1;
                }
            }
            SyncEntityType::Tag => {
                if !hydrated_tags.contains(entity_id.as_str())
                    && delete_tag_permanent_idempotent(storage, &entity_id, now_ms)?
                {
                    stats.tags_deleted += 1;
                }
            }
            SyncEntityType::Folder => {
                if !hydrated_folders.contains(entity_id.as_str())
                    && delete_folder_permanent_idempotent(storage, &entity_id, now_ms)?
                {
                    stats.folders_deleted += 1;
                }
            }
            SyncEntityType::Config => {
                if !hydrated_configs.contains(entity_id.as_str())
                    && storage.delete_config(&entity_id)?
                {
                    stats.configs_deleted += 1;
                }
            }
        }
    }

    storage.set_last_synced_seq(stats.latest_seq, now_ms)?;
    Ok(stats)
}

pub async fn pull_delta_once(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &DeltaPullConfig,
    now_ms: i64,
) -> Result<(DeltaPageStats, bool), SyncError> {
    pull_delta_once_with_vmk(client, storage, config, None, now_ms).await
}

pub async fn pull_delta_once_with_vmk(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &DeltaPullConfig,
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
) -> Result<(DeltaPageStats, bool), SyncError> {
    let since_seq = storage.last_synced_seq()?;
    let delta = client
        .fetch_delta(since_seq, config.page_limit, config.folder_id.as_deref())
        .await?;
    let has_more = delta.has_more;
    let stats = apply_delta_page_with_vmk(storage, &delta, vmk, now_ms)?;
    Ok((stats, has_more))
}

pub async fn pull_delta_all(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &DeltaPullConfig,
) -> Result<DeltaPullReport, SyncError> {
    pull_delta_all_with_vmk(client, storage, config, None).await
}

pub async fn pull_delta_all_with_vmk(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &DeltaPullConfig,
    vmk: Option<&VaultMasterKey>,
) -> Result<DeltaPullReport, SyncError> {
    let starting_seq = storage.last_synced_seq()?;
    let mut report = DeltaPullReport {
        starting_seq,
        latest_seq: starting_seq,
        ..Default::default()
    };

    loop {
        let before_seq = storage.last_synced_seq()?;
        let now_ms = current_epoch_ms();
        let (page, has_more) =
            pull_delta_once_with_vmk(client, storage, config, vmk, now_ms).await?;

        report.pages_fetched += 1;
        report.latest_seq = page.latest_seq;
        report.entries_applied += page.entries_applied;
        report.items_upserted += page.items_upserted;
        report.items_deleted += page.items_deleted;
        report.folders_upserted += page.folders_upserted;
        report.folders_deleted += page.folders_deleted;
        report.tags_upserted += page.tags_upserted;
        report.tags_deleted += page.tags_deleted;
        report.configs_upserted += page.configs_upserted;
        report.configs_deleted += page.configs_deleted;

        if !has_more {
            break;
        }
        if page.latest_seq <= before_seq && page.entries_applied == 0 {
            return Err(SyncError::SyncLoopStalled {
                last_seq: before_seq,
            });
        }
    }

    Ok(report)
}

pub(crate) fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

use crate::client::SyncHttpClient;
use crate::config::OutboxPushConfig;
use crate::delta::current_epoch_ms;
use crate::error::SyncError;
use crate::reconcile::{
    delete_folder_permanent_idempotent, delete_item_permanent_idempotent,
    delete_tag_permanent_idempotent, sync_valid_outgoing_links, upsert_folders_topological,
    upsert_item_detail_for_applied_push, upsert_item_detail_safely,
    upsert_item_detail_unconditional, upsert_tag_reconciled, valid_outgoing_links,
};
use crate::types::{
    OutboxPushReport, PushMutationOutcome, PushMutationResult, PushMutationStatus, PushOutcomeKind,
};
use std::collections::{HashMap, HashSet};
use typica_crypto::VaultMasterKey;
use typica_model::{PushMutation, SyncEntityType, SyncOp, SyncPushResponse};
use typica_storage::{BlobCache, OutboxEntry, Storage, exponential_backoff_ms};

pub async fn push_outbox_once(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    now_ms: i64,
) -> Result<OutboxPushReport, SyncError> {
    push_outbox_once_with_vmk(client, storage, config, None, now_ms).await
}

pub async fn push_outbox_once_with_vmk(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
) -> Result<OutboxPushReport, SyncError> {
    let mut uploaded_blobs = HashSet::new();
    push_outbox_once_internal(
        client,
        storage,
        config,
        vmk,
        None,
        &mut uploaded_blobs,
        now_ms,
    )
    .await
}

async fn push_outbox_once_internal(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    vmk: Option<&VaultMasterKey>,
    blob_cache: Option<&BlobCache>,
    uploaded_blobs: &mut HashSet<String>,
    now_ms: i64,
) -> Result<OutboxPushReport, SyncError> {
    let limit = config.batch_size.clamp(1, 100);
    let entries = storage.claim_due_outbox(limit, now_ms)?;
    if entries.is_empty() {
        return Ok(OutboxPushReport::default());
    }
    let ids: Vec<i64> = entries.iter().map(|e| e.id).collect();

    if let Some(cache) = blob_cache
        && let Err(err) = upload_pending_blobs_for_entries(
            client,
            storage,
            cache,
            &entries,
            now_ms,
            uploaded_blobs,
        )
        .await
    {
        let _ = storage.requeue_in_flight_ids(&ids, now_ms);
        return Err(err);
    }

    let mut report = OutboxPushReport::default();
    let should_fallback = match push_single_batch(
        client,
        storage,
        config,
        &entries,
        vmk,
        now_ms,
        &mut report,
    )
    .await
    {
        Ok(fallback) => fallback,
        Err(err) => {
            let _ = storage.requeue_in_flight_with_error(Some(&ids), &err.to_string(), now_ms);
            return Err(err);
        }
    };

    if should_fallback {
        for entry in &entries {
            let prev_retried = report.retried_count;
            if let Err(err) = push_single_batch(
                client,
                storage,
                config,
                std::slice::from_ref(entry),
                vmk,
                now_ms,
                &mut report,
            )
            .await
            {
                let _ = storage.requeue_in_flight_with_error(Some(&ids), &err.to_string(), now_ms);
                return Err(err);
            }
            if report.retried_count > prev_retried {
                storage.requeue_in_flight_ids(&ids, now_ms)?;
                break;
            }
        }
    }
    Ok(report)
}

pub async fn push_outbox_all(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
) -> Result<OutboxPushReport, SyncError> {
    push_outbox_all_with_vmk(client, storage, config, None).await
}

pub async fn push_outbox_all_with_vmk(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    vmk: Option<&VaultMasterKey>,
) -> Result<OutboxPushReport, SyncError> {
    push_outbox_all_with_vmk_and_blobs(client, storage, config, vmk, None).await
}

pub(crate) async fn push_outbox_all_with_vmk_and_blobs(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    vmk: Option<&VaultMasterKey>,
    blob_cache: Option<&BlobCache>,
) -> Result<OutboxPushReport, SyncError> {
    let mut aggregate = OutboxPushReport::default();
    let mut uploaded_blobs = HashSet::new();
    loop {
        let now_ms = current_epoch_ms();
        let batch = push_outbox_once_internal(
            client,
            storage,
            config,
            vmk,
            blob_cache,
            &mut uploaded_blobs,
            now_ms,
        )
        .await?;
        if batch.mutations_processed == 0 {
            break;
        }
        aggregate.batches_sent += batch.batches_sent;
        aggregate.mutations_processed += batch.mutations_processed;
        aggregate.applied_count += batch.applied_count;
        aggregate.conflict_count += batch.conflict_count;
        aggregate.retried_count += batch.retried_count;
        aggregate.failed_count += batch.failed_count;
        aggregate.latest_seq = aggregate.latest_seq.max(batch.latest_seq);
        aggregate.outcomes.extend(batch.outcomes);

        if batch.retried_count > 0
            || (batch.applied_count == 0 && batch.conflict_count == 0 && batch.failed_count == 0)
        {
            break;
        }
    }
    Ok(aggregate)
}

async fn upload_pending_blobs_for_entries(
    client: &SyncHttpClient,
    storage: &Storage,
    cache: &BlobCache,
    entries: &[OutboxEntry],
    now_ms: i64,
    uploaded: &mut HashSet<String>,
) -> Result<(), SyncError> {
    for entry in entries {
        if entry.entity_type != SyncEntityType::Item || entry.op == SyncOp::Delete {
            continue;
        }
        let sha_opt = entry
            .data
            .as_ref()
            .and_then(|d| d.get("blob_sha256"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                entry
                    .entity_id
                    .as_deref()
                    .and_then(|id| storage.get_item(id).ok().flatten())
                    .and_then(|item| item.blob_sha256)
            });
        let Some(sha) = sha_opt else {
            continue;
        };
        if !uploaded.insert(sha.clone()) {
            continue;
        }
        if let Some(bytes) = cache.get(storage, &sha, now_ms)? {
            let meta = storage.get_blob_meta(&sha)?;
            let mime = meta
                .as_ref()
                .map_or("application/octet-stream", |m| m.mime_type.as_str());
            let is_encrypted = meta.as_ref().is_some_and(|m| m.is_encrypted);
            let thumb_r2_key = meta.as_ref().and_then(|m| m.thumb_r2_key.as_deref());
            let result = client
                .upload_blob(&bytes, mime, is_encrypted, thumb_r2_key)
                .await?;
            storage.upsert_blob_meta(&result.blob)?;
        }
    }
    Ok(())
}

async fn push_single_batch(
    client: &SyncHttpClient,
    storage: &Storage,
    config: &OutboxPushConfig,
    entries: &[OutboxEntry],
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
    report: &mut OutboxPushReport,
) -> Result<bool, SyncError> {
    let mutations: Vec<PushMutation> = entries.iter().map(OutboxEntry::to_push_mutation).collect();
    report.batches_sent += 1;

    match client.push_mutations(&mutations).await {
        Ok(resp) => {
            apply_push_response(storage, config, entries, &resp, vmk, now_ms, report)?;
            Ok(false)
        }
        Err(err @ SyncError::Unauthorized { .. }) => {
            let ids: Vec<i64> = entries.iter().map(|e| e.id).collect();
            storage.requeue_in_flight_ids(&ids, now_ms)?;
            Err(err)
        }
        Err(SyncError::HttpStatus {
            status: 409,
            body: Some(ref body_val),
            ..
        }) => {
            if let Ok(resp) = serde_json::from_value::<SyncPushResponse>(body_val.clone()) {
                apply_push_response(storage, config, entries, &resp, vmk, now_ms, report)?;
                return Ok(false);
            }
            if entries.len() == 1
                && let Ok(single) = serde_json::from_value::<PushMutationResult>(body_val.clone())
            {
                let synth = SyncPushResponse {
                    results: vec![serde_json::to_value(single)?],
                    conflicts: vec![],
                    latest_seq: 0,
                };
                apply_push_response(storage, config, entries, &synth, vmk, now_ms, report)?;
                return Ok(false);
            }
            if entries.len() > 1 {
                return Ok(true);
            }
            let reason = body_val.to_string();
            mark_entry_terminal_failure(storage, &entries[0], &reason, now_ms, report)?;
            Ok(false)
        }
        Err(err) if err.is_transient() => {
            let err_msg = err.to_string();
            let retry_after = err.retry_after_ms();
            for entry in entries {
                let backoff = exponential_backoff_ms(
                    entry.attempt_count,
                    config.base_backoff_ms,
                    config.max_backoff_ms,
                );
                let delay_ms = retry_after.map_or(backoff, |ra| backoff.max(ra));
                let exceeded = config
                    .max_attempts
                    .is_some_and(|max| entry.attempt_count.saturating_add(1) >= max);
                if exceeded {
                    mark_entry_terminal_failure(storage, entry, &err_msg, now_ms, report)?;
                } else {
                    let updated = storage.mark_outbox_retry(
                        &entry.client_mutation_id,
                        &err_msg,
                        now_ms,
                        delay_ms,
                    )?;
                    report.mutations_processed += 1;
                    report.retried_count += 1;
                    report.outcomes.push(PushMutationOutcome {
                        client_mutation_id: entry.client_mutation_id.clone(),
                        entity_type: entry.entity_type,
                        entity_id: entry.entity_id.clone(),
                        op: entry.op,
                        kind: PushOutcomeKind::Retried {
                            attempt_count: updated.attempt_count,
                            next_retry_at: updated.next_retry_at,
                            error: err_msg.clone(),
                        },
                    });
                }
            }
            Ok(false)
        }
        Err(err) => {
            if entries.len() > 1 {
                return Ok(true);
            }
            let err_msg = err.to_string();
            mark_entry_terminal_failure(storage, &entries[0], &err_msg, now_ms, report)?;
            Ok(false)
        }
    }
}

fn mark_entry_terminal_failure(
    storage: &Storage,
    entry: &OutboxEntry,
    reason: &str,
    now_ms: i64,
    report: &mut OutboxPushReport,
) -> Result<(), SyncError> {
    storage.mark_outbox_failed(&entry.client_mutation_id, reason, now_ms)?;
    report.mutations_processed += 1;
    report.failed_count += 1;
    report.outcomes.push(PushMutationOutcome {
        client_mutation_id: entry.client_mutation_id.clone(),
        entity_type: entry.entity_type,
        entity_id: entry.entity_id.clone(),
        op: entry.op,
        kind: PushOutcomeKind::Failed {
            error: reason.to_owned(),
        },
    });
    Ok(())
}

fn apply_push_response(
    storage: &Storage,
    config: &OutboxPushConfig,
    entries: &[OutboxEntry],
    resp: &SyncPushResponse,
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
    report: &mut OutboxPushReport,
) -> Result<(), SyncError> {
    report.latest_seq = report.latest_seq.max(resp.latest_seq);

    let mut by_id: HashMap<String, PushMutationResult> = HashMap::with_capacity(resp.results.len());
    for raw in &resp.results {
        if let Ok(parsed) = serde_json::from_value::<PushMutationResult>(raw.clone()) {
            by_id.insert(parsed.client_mutation_id.clone(), parsed);
        }
    }

    for entry in entries {
        let Some(res) = by_id.remove(&entry.client_mutation_id) else {
            let delay = exponential_backoff_ms(
                entry.attempt_count,
                config.base_backoff_ms,
                config.max_backoff_ms,
            );
            let msg = "missing mutation result in push response";
            let updated =
                storage.mark_outbox_retry(&entry.client_mutation_id, msg, now_ms, delay)?;
            report.mutations_processed += 1;
            report.retried_count += 1;
            report.outcomes.push(PushMutationOutcome {
                client_mutation_id: entry.client_mutation_id.clone(),
                entity_type: entry.entity_type,
                entity_id: entry.entity_id.clone(),
                op: entry.op,
                kind: PushOutcomeKind::Retried {
                    attempt_count: updated.attempt_count,
                    next_retry_at: updated.next_retry_at,
                    error: msg.to_owned(),
                },
            });
            continue;
        };

        match res.status {
            PushMutationStatus::Applied => {
                persist_applied_result(storage, entry.id, &res, now_ms)?;
                storage.mark_outbox_acked(&entry.client_mutation_id, now_ms)?;
                report.mutations_processed += 1;
                report.applied_count += 1;
                report.outcomes.push(PushMutationOutcome {
                    client_mutation_id: entry.client_mutation_id.clone(),
                    entity_type: entry.entity_type,
                    entity_id: Some(res.entity_id),
                    op: res.op,
                    kind: PushOutcomeKind::Applied {
                        seq: res.seq,
                        replayed: res.replayed,
                    },
                });
            }
            PushMutationStatus::Conflict => {
                let (conflict_item_id, reason) =
                    persist_conflict_result(storage, &res, vmk, now_ms)?;
                storage.mark_outbox_failed(&entry.client_mutation_id, &reason, now_ms)?;
                report.mutations_processed += 1;
                report.conflict_count += 1;
                report.outcomes.push(PushMutationOutcome {
                    client_mutation_id: entry.client_mutation_id.clone(),
                    entity_type: entry.entity_type,
                    entity_id: Some(res.entity_id),
                    op: res.op,
                    kind: PushOutcomeKind::Conflict {
                        conflict_item_id,
                        reason,
                    },
                });
            }
        }
    }

    if config.prune_acked && report.applied_count > 0 {
        storage.prune_acked_outbox(None)?;
    }

    Ok(())
}

fn persist_applied_result(
    storage: &Storage,
    outbox_id: i64,
    res: &PushMutationResult,
    now_ms: i64,
) -> Result<(), SyncError> {
    if let Some(ref detail) = res.item {
        if upsert_item_detail_for_applied_push(storage, detail, outbox_id, now_ms)? {
            sync_valid_outgoing_links(storage, std::slice::from_ref(detail))?;
        }
        return Ok(());
    }
    if let Some(ref folder) = res.folder {
        upsert_folders_topological(storage, std::slice::from_ref(folder))?;
        return Ok(());
    }
    if let Some(ref tag) = res.tag {
        upsert_tag_reconciled(storage, tag, now_ms)?;
        return Ok(());
    }
    if let Some(ref entry) = res.entry {
        storage.upsert_config_from_sync(entry)?;
        return Ok(());
    }

    if res.op == SyncOp::Delete {
        let permanent = res.permanent.unwrap_or(false);
        let deleted_at = res.deleted_at.unwrap_or(now_ms);
        match res.entity_type {
            SyncEntityType::Item => {
                if permanent {
                    delete_item_permanent_idempotent(storage, &res.entity_id, now_ms)?;
                } else if let Some(mut detail) = storage.get_item_detail(&res.entity_id)? {
                    detail.item.deleted_at = Some(deleted_at);
                    detail.item.updated_at = deleted_at;
                    if let Some(rev) = res.revision {
                        detail.item.revision = rev;
                    }
                    let tag_ids: Vec<String> = detail.tags.iter().map(|t| t.id.clone()).collect();
                    let links =
                        valid_outgoing_links(storage, &detail.item.id, &detail.outgoing_links)?;
                    storage.upsert_item(&detail.item, &tag_ids, &links)?;
                }
            }
            SyncEntityType::Folder => {
                if permanent {
                    delete_folder_permanent_idempotent(storage, &res.entity_id, now_ms)?;
                } else if let Some(mut folder) = storage.get_folder(&res.entity_id)? {
                    folder.deleted_at = Some(deleted_at);
                    folder.updated_at = deleted_at;
                    storage.upsert_folder(&folder)?;
                }
            }
            SyncEntityType::Tag => {
                if permanent {
                    delete_tag_permanent_idempotent(storage, &res.entity_id, now_ms)?;
                } else if let Some(mut tag) = storage.get_tag(&res.entity_id)? {
                    tag.deleted_at = Some(deleted_at);
                    storage.upsert_tag(&tag)?;
                }
            }
            SyncEntityType::Config => {
                storage.apply_config_sync_delta(
                    &[],
                    &[res.entity_id.as_str()],
                    &[res.entity_id.as_str()],
                    now_ms,
                )?;
            }
        }
    }

    Ok(())
}

fn persist_conflict_result(
    storage: &Storage,
    res: &PushMutationResult,
    vmk: Option<&VaultMasterKey>,
    now_ms: i64,
) -> Result<(Option<String>, String), SyncError> {
    let nested = res.conflict.as_ref();
    let current_item = res
        .current_item
        .as_ref()
        .or_else(|| nested.and_then(|c| c.current_item.as_ref()));
    let conflict_item = res
        .conflict_item
        .as_ref()
        .or_else(|| nested.and_then(|c| c.conflict_item.as_ref()));
    let conflict_item_id = res
        .conflict_item_id
        .clone()
        .or_else(|| nested.and_then(|c| c.conflict_item_id.clone()))
        .or_else(|| conflict_item.map(|i| i.item.id.clone()));
    let current_entry = res
        .current_entry
        .as_ref()
        .or_else(|| nested.and_then(|c| c.current_entry.as_ref()));

    match res.entity_type {
        SyncEntityType::Item => {
            if let Some(curr) = current_item {
                upsert_item_detail_unconditional(storage, curr, now_ms)?;
            }
            let conf_upserted = if let Some(conf) = conflict_item {
                upsert_item_detail_safely(storage, conf, now_ms)?
            } else {
                false
            };
            if let Some(curr) = current_item {
                sync_valid_outgoing_links(storage, std::slice::from_ref(curr))?;
            }
            if let Some(conf) = conflict_item {
                if conf_upserted {
                    sync_valid_outgoing_links(storage, std::slice::from_ref(conf))?;
                }
                if let Some(master_key) = vmk {
                    let _ = storage.rekey_verified_conflict_copy_at(
                        master_key,
                        &conf.item.id,
                        now_ms,
                    )?;
                }
            }
            if current_item.is_none() && (conflict_item.is_some() || res.op == SyncOp::Delete) {
                delete_item_permanent_idempotent(storage, &res.entity_id, now_ms)?;
            }
        }
        SyncEntityType::Config => {
            let base_rev = res
                .base_revision
                .or_else(|| nested.and_then(|c| c.base_revision));
            if let Some(entry) = current_entry {
                if base_rev.is_some_and(|base| entry.revision < base) {
                    storage.apply_config_sync_delta(
                        std::slice::from_ref(entry),
                        &[],
                        &[entry.key.as_str()],
                        now_ms,
                    )?;
                } else {
                    storage.upsert_config_from_sync(entry)?;
                }
            } else {
                storage.apply_config_sync_delta(
                    &[],
                    &[res.entity_id.as_str()],
                    &[res.entity_id.as_str()],
                    now_ms,
                )?;
            }
        }
        SyncEntityType::Folder | SyncEntityType::Tag => {}
    }

    let base_rev = res
        .base_revision
        .or_else(|| nested.and_then(|c| c.base_revision))
        .unwrap_or(0);
    let curr_rev = res
        .current_revision
        .or_else(|| nested.and_then(|c| c.current_revision))
        .unwrap_or(0);
    let reason = nested
        .and_then(|c| c.reason.as_deref())
        .unwrap_or("revision_mismatch");
    let description = match &conflict_item_id {
        Some(cid) => {
            format!("conflict ({reason}): base={base_rev}, server={curr_rev}, conflict_item={cid}")
        }
        None => format!("conflict ({reason}): base={base_rev}, server={curr_rev}"),
    };

    Ok((conflict_item_id, description))
}

use crate::error::SyncError;
use std::collections::{HashMap, HashSet};
use typica_model::{BlobMeta, Folder, ItemDetail, ItemLink, ItemLinkNeighbor, Tag, TagSummary};
use typica_storage::{ItemFilter, Storage};

pub(crate) fn upsert_folders_topological(
    storage: &Storage,
    folders: &[Folder],
) -> Result<(), SyncError> {
    if folders.is_empty() {
        return Ok(());
    }
    let by_id: HashMap<&str, &Folder> = folders.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut remaining: Vec<&Folder> = folders.iter().collect();
    let mut inserted: HashSet<String> = HashSet::with_capacity(folders.len());

    while !remaining.is_empty() {
        let mut next_remaining = Vec::new();
        let mut progressed = false;

        for folder in remaining {
            let parent_ready = match folder.parent_id.as_deref() {
                None => true,
                Some(pid) if pid == folder.id => true,
                Some(pid) => {
                    inserted.contains(pid)
                        || !by_id.contains_key(pid)
                        || storage.get_folder(pid)?.is_some()
                }
            };
            if parent_ready {
                let mut normalized = folder.clone();
                if let Some(ref pid) = normalized.parent_id
                    && (pid == &normalized.id || storage.get_folder(pid)?.is_none())
                {
                    normalized.parent_id = None;
                }
                storage.upsert_folder(&normalized)?;
                inserted.insert(normalized.id);
                progressed = true;
            } else {
                next_remaining.push(folder);
            }
        }

        if !progressed {
            for folder in next_remaining {
                let mut normalized = folder.clone();
                if let Some(ref pid) = normalized.parent_id
                    && storage.get_folder(pid)?.is_none()
                {
                    normalized.parent_id = None;
                }
                storage.upsert_folder(&normalized)?;
                inserted.insert(normalized.id);
            }
            break;
        }
        remaining = next_remaining;
    }

    Ok(())
}

pub(crate) fn upsert_tag_reconciled(
    storage: &Storage,
    tag: &Tag,
    now_ms: i64,
) -> Result<(), SyncError> {
    if let Some(existing_by_name) = storage.get_tag_by_name(&tag.name)?
        && existing_by_name.id != tag.id
    {
        let affected_items = storage.list_items(&ItemFilter {
            tag: Some(existing_by_name.id.clone()),
            include_deleted: true,
            limit: 100_000,
            offset: 0,
            ..Default::default()
        })?;
        let mut item_tag_updates = Vec::with_capacity(affected_items.len());
        for item in affected_items {
            if let Some(detail) = storage.get_item_detail(&item.id)? {
                let mut next_ids: Vec<String> = detail
                    .tags
                    .into_iter()
                    .map(|t| {
                        if t.id == existing_by_name.id {
                            tag.id.clone()
                        } else {
                            t.id
                        }
                    })
                    .collect();
                next_ids.sort();
                next_ids.dedup();
                item_tag_updates.push((item.id, next_ids));
            }
        }
        storage.delete_tag(&existing_by_name.id, true, now_ms)?;
        storage.upsert_tag(tag)?;
        for (item_id, tag_ids) in item_tag_updates {
            storage.set_item_tags(&item_id, &tag_ids)?;
        }
        return Ok(());
    }

    storage.upsert_tag(tag)?;
    Ok(())
}

fn ensure_tag_summary(
    storage: &Storage,
    summary: &TagSummary,
    now_ms: i64,
) -> Result<(), SyncError> {
    if storage.get_tag(&summary.id)?.is_some() {
        return Ok(());
    }
    let tag = Tag {
        id: summary.id.clone(),
        name: summary.name.clone(),
        color: summary.color.clone(),
        created_at: now_ms,
        deleted_at: None,
    };
    upsert_tag_reconciled(storage, &tag, now_ms)
}

fn ensure_blob_meta_for_item(
    storage: &Storage,
    item: &typica_model::Item,
) -> Result<(), SyncError> {
    let Some(ref sha) = item.blob_sha256 else {
        return Ok(());
    };
    if storage.get_blob_meta(sha)?.is_some() {
        return Ok(());
    }
    let meta = BlobMeta {
        sha256: sha.clone(),
        r2_key: BlobMeta::r2_key_for_sha256(sha)?,
        mime_type: item.mime_type.clone(),
        byte_size: item.byte_size,
        is_encrypted: item.is_encrypted(),
        thumb_r2_key: None,
        created_at: item.created_at,
    };
    storage.upsert_blob_meta(&meta)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum SyncUpsertPolicy {
    Safe { excluding_outbox_id: Option<i64> },
    Unconditional,
}

fn reconcile_item_detail(
    storage: &Storage,
    detail: &ItemDetail,
    now_ms: i64,
    policy: SyncUpsertPolicy,
) -> Result<bool, SyncError> {
    if let SyncUpsertPolicy::Safe {
        excluding_outbox_id,
    } = policy
        && !storage.can_apply_sync_item_upsert(&detail.item, excluding_outbox_id)?
    {
        return Ok(false);
    }

    for tag_summary in &detail.tags {
        ensure_tag_summary(storage, tag_summary, now_ms)?;
    }
    ensure_blob_meta_for_item(storage, &detail.item)?;

    let mut item = detail.item.clone();
    if let Some(ref fid) = item.folder_id
        && storage.get_folder(fid)?.is_none()
    {
        item.folder_id = None;
    }

    let preserved_links = if detail.outgoing_links.is_empty() {
        match storage.get_item_detail(&item.id)? {
            Some(existing) => valid_outgoing_links(storage, &item.id, &existing.outgoing_links)?,
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let tag_ids: Vec<String> = detail.tags.iter().map(|t| t.id.clone()).collect();
    match policy {
        SyncUpsertPolicy::Safe {
            excluding_outbox_id,
        } => Ok(storage.upsert_item_from_sync_safely(
            &item,
            &tag_ids,
            &preserved_links,
            excluding_outbox_id,
        )?),
        SyncUpsertPolicy::Unconditional => {
            storage.upsert_item(&item, &tag_ids, &preserved_links)?;
            Ok(true)
        }
    }
}

pub(crate) fn upsert_item_detail_safely(
    storage: &Storage,
    detail: &ItemDetail,
    now_ms: i64,
) -> Result<bool, SyncError> {
    reconcile_item_detail(
        storage,
        detail,
        now_ms,
        SyncUpsertPolicy::Safe {
            excluding_outbox_id: None,
        },
    )
}

pub(crate) fn upsert_item_detail_for_applied_push(
    storage: &Storage,
    detail: &ItemDetail,
    outbox_id: i64,
    now_ms: i64,
) -> Result<bool, SyncError> {
    reconcile_item_detail(
        storage,
        detail,
        now_ms,
        SyncUpsertPolicy::Safe {
            excluding_outbox_id: Some(outbox_id),
        },
    )
}

pub(crate) fn upsert_item_detail_unconditional(
    storage: &Storage,
    detail: &ItemDetail,
    now_ms: i64,
) -> Result<(), SyncError> {
    let _ = reconcile_item_detail(storage, detail, now_ms, SyncUpsertPolicy::Unconditional)?;
    Ok(())
}

pub(crate) fn valid_outgoing_links(
    storage: &Storage,
    source_item_id: &str,
    neighbors: &[ItemLinkNeighbor],
) -> Result<Vec<ItemLink>, SyncError> {
    let mut links = Vec::new();
    for neighbor in neighbors {
        if neighbor.source_item_id == source_item_id
            && neighbor.target_item_id != source_item_id
            && storage.get_item(&neighbor.target_item_id)?.is_some()
        {
            links.push(ItemLink {
                source_item_id: neighbor.source_item_id.clone(),
                target_item_id: neighbor.target_item_id.clone(),
                link_type: neighbor.link_type,
                context_snippet: neighbor.context_snippet.clone(),
            });
        }
    }
    Ok(links)
}

pub(crate) fn sync_valid_outgoing_links(
    storage: &Storage,
    items: &[ItemDetail],
) -> Result<(), SyncError> {
    for detail in items {
        if detail.outgoing_links.is_empty() {
            continue;
        }
        let links = valid_outgoing_links(storage, &detail.item.id, &detail.outgoing_links)?;
        storage.set_item_links(&detail.item.id, &links)?;
    }
    Ok(())
}

pub(crate) fn delete_item_permanent_idempotent(
    storage: &Storage,
    id: &str,
    now_ms: i64,
) -> Result<bool, SyncError> {
    match storage.delete_item(id, true, "sync", now_ms) {
        Ok(()) => Ok(true),
        Err(typica_storage::StorageError::NotFound { .. }) => Ok(false),
        Err(err) => Err(SyncError::Storage(err)),
    }
}

pub(crate) fn delete_folder_permanent_idempotent(
    storage: &Storage,
    id: &str,
    now_ms: i64,
) -> Result<bool, SyncError> {
    match storage.delete_folder(id, true, now_ms) {
        Ok(()) => Ok(true),
        Err(typica_storage::StorageError::NotFound { .. }) => Ok(false),
        Err(err) => Err(SyncError::Storage(err)),
    }
}

pub(crate) fn delete_tag_permanent_idempotent(
    storage: &Storage,
    id: &str,
    now_ms: i64,
) -> Result<bool, SyncError> {
    match storage.delete_tag(id, true, now_ms) {
        Ok(()) => Ok(true),
        Err(typica_storage::StorageError::NotFound { .. }) => Ok(false),
        Err(err) => Err(SyncError::Storage(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::upsert_item_detail_safely;
    use typica_crypto::{KdfParams, encrypt_inline_item, setup_vault_credentials};
    use typica_model::{
        AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, FolderCreate, Item, ItemCreate,
        ItemDetail, ItemKind,
    };
    use typica_storage::Storage;

    #[test]
    fn upsert_item_detail_safely_preserves_rekeyed_row_while_pending_and_after_ack() {
        let storage = Storage::open_in_memory().unwrap();
        let bundle = setup_vault_credentials("reconcile-pass", KdfParams::interactive()).unwrap();
        storage
            .create_folder(
                FolderCreate {
                    id: Some("f1".to_owned()),
                    parent_id: None,
                    name: "Vault".to_owned(),
                    icon: None,
                    sort_order: None,
                    is_vault: Some(true),
                    ai_index_policy: None,
                },
                100,
            )
            .unwrap();

        let orig_enc =
            encrypt_inline_item(&bundle.vmk, "vk_1", "orig", "Orig", Some("OrigBody")).unwrap();
        storage
            .create_item(
                ItemCreate {
                    id: Some("orig".to_owned()),
                    folder_id: Some("f1".to_owned()),
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                    content_inline: orig_enc.content_inline,
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::E2eeV1,
                    encryption_meta: Some(serde_json::to_value(&orig_enc.encryption_meta).unwrap()),
                    ai_index_status: Some(AiIndexStatus::Disabled),
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                },
                "sync",
                100,
            )
            .unwrap();

        let conf_enc = encrypt_inline_item(
            &bundle.vmk,
            "vk_1",
            "orig",
            "Conflict",
            Some("ConflictBody"),
        )
        .unwrap();
        let mut conf_meta = conf_enc.encryption_meta.clone();
        conf_meta.source_item_id = Some("orig".to_owned());
        let stale_conf_detail = ItemDetail {
            item: Item {
                id: "conf".to_owned(),
                folder_id: Some("f1".to_owned()),
                kind: ItemKind::Markdown,
                mime_type: "text/markdown".to_owned(),
                title: ENCRYPTED_TITLE_PLACEHOLDER.to_owned(),
                content_inline: conf_enc.content_inline.clone(),
                blob_sha256: None,
                blob_url: None,
                byte_size: conf_enc.content_inline.as_deref().map_or(0, str::len) as u64,
                metadata: serde_json::json!({}),
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conf_meta).unwrap()),
                ai_index_status: AiIndexStatus::Disabled,
                revision: 1,
                pinned: false,
                created_at: 100,
                updated_at: 100,
                deleted_at: None,
            },
            tags: Vec::new(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
        };
        assert!(upsert_item_detail_safely(&storage, &stale_conf_detail, 100).unwrap());
        assert!(
            storage
                .rekey_verified_conflict_copy_at(&bundle.vmk, "conf", 200)
                .unwrap()
        );
        let rekeyed = storage.get_item("conf").unwrap().unwrap();
        assert_eq!(rekeyed.revision, 2);

        assert!(!upsert_item_detail_safely(&storage, &stale_conf_detail, 300).unwrap());
        let mut same_rev_server_alias = stale_conf_detail.clone();
        same_rev_server_alias.item.revision = 2;
        assert!(!upsert_item_detail_safely(&storage, &same_rev_server_alias, 300).unwrap());
        let still_rekeyed = storage.get_item("conf").unwrap().unwrap();
        assert_eq!(still_rekeyed.content_inline, rekeyed.content_inline);
        assert_eq!(still_rekeyed.encryption_meta, rekeyed.encryption_meta);

        let entry = storage.peek_outbox(1, i64::MAX).unwrap().pop().unwrap();
        storage
            .mark_outbox_acked(&entry.client_mutation_id, 400)
            .unwrap();
        storage.prune_acked_outbox(None).unwrap();

        assert!(!upsert_item_detail_safely(&storage, &stale_conf_detail, 500).unwrap());
        assert!(!upsert_item_detail_safely(&storage, &same_rev_server_alias, 500).unwrap());
        let after_ack = storage.get_item("conf").unwrap().unwrap();
        assert_eq!(after_ack.revision, 2);
        assert_eq!(after_ack.content_inline, rekeyed.content_inline);
        assert_eq!(after_ack.encryption_meta, rekeyed.encryption_meta);
    }
}

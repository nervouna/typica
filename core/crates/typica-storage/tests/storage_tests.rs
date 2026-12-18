use serde_json::json;
use std::collections::HashSet;
use std::time::Instant;
use tempfile::tempdir;
use typica_crypto::{
    KdfParams, derive_vault_master_key, encrypt_inline_item, generate_vault_salt_with_params,
    setup_vault_credentials,
};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ConfigEntry, ENCRYPTED_TITLE_PLACEHOLDER,
    EncryptionMode, FolderCreate, FolderPatch, ItemCreate, ItemKind, ItemLink, ItemPatch, LinkType,
    MAX_INLINE_CONTENT_BYTES, PushMutation, SyncEntityType, SyncOp,
};
use typica_storage::{
    BlobCache, CURRENT_SCHEMA_VERSION, DateFilterField, GraphSnapshot, ItemFilter,
    LocalSearchQuery, OutboxStatus, Storage, StorageError, VaultSearchIndex,
    VaultTransitionOptions, augment_text_for_fts, augment_text_with_cjk_bigrams,
    build_fts_match_query, exponential_backoff_ms, extract_cjk_bigrams, extract_cjk_fts_tokens,
};

#[test]
fn temp_dir_sqlite_wal_cold_open_latency_and_schema() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("nested").join("typica.db");

    {
        let storage = Storage::open(&db_path).unwrap();
        assert_eq!(storage.journal_mode().unwrap().to_lowercase(), "wal");
        assert!(storage.schema_version().unwrap() >= 1);

        let tables = storage.table_names().unwrap();
        for required in [
            "folders",
            "items",
            "blobs",
            "item_revisions",
            "tags",
            "item_tags",
            "item_links",
            "items_fts",
            "config_entries",
            "sync_state",
            "mutation_outbox",
            "blob_cache_entries",
        ] {
            assert!(
                tables.iter().any(|name| name == required),
                "missing table {required}"
            );
        }

        storage
            .create_item(
                ItemCreate {
                    id: Some("01JITEM0000000000000000001".to_owned()),
                    folder_id: None,
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some("Cold start note".to_owned()),
                    content_inline: Some("# Hello Typica".to_owned()),
                    blob_sha256: None,
                    metadata: Some(json!({"word_count": 2})),
                    extracted_text: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: Some(true),
                    tags: None,
                    tag_ids: None,
                },
                "owner",
                1_700_000_000_000,
            )
            .unwrap();
    }

    let start = Instant::now();
    let reopened = Storage::open(&db_path).unwrap();
    let item = reopened
        .get_item("01JITEM0000000000000000001")
        .unwrap()
        .unwrap();
    let elapsed = start.elapsed();
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    println!("MEASURED_COLD_START_MS={:.2}", elapsed_ms);

    assert_eq!(reopened.journal_mode().unwrap().to_lowercase(), "wal");
    assert_eq!(item.title, "Cold start note");
    assert!(item.pinned);
    assert!(
        elapsed_ms < 80.0,
        "cold open + read took {:.2}ms (>= 80ms)",
        elapsed_ms
    );
}

#[test]
fn folders_tags_links_revisions_config_and_sync_state_crud() {
    let storage = Storage::open_in_memory().unwrap();

    let root = storage
        .create_folder(
            FolderCreate {
                id: Some("01JFLD00000000000000000001".to_owned()),
                parent_id: None,
                name: "Research".to_owned(),
                icon: Some(Some("book".to_owned())),
                sort_order: Some(1),
                is_vault: Some(false),
                ai_index_policy: Some(AiIndexPolicy::Enabled),
            },
            1_000,
        )
        .unwrap();
    assert_eq!(root.name, "Research");
    assert_eq!(root.ai_index_policy, AiIndexPolicy::Enabled);

    let child = storage
        .create_folder(
            FolderCreate {
                id: Some("01JFLD00000000000000000002".to_owned()),
                parent_id: Some(Some(root.id.clone())),
                name: "Papers".to_owned(),
                icon: None,
                sort_order: Some(2),
                is_vault: None,
                ai_index_policy: None,
            },
            1_100,
        )
        .unwrap();

    let cycle_err = storage
        .patch_folder(
            &root.id,
            FolderPatch {
                parent_id: Some(Some(child.id.clone())),
                ..Default::default()
            },
            1_200,
        )
        .unwrap_err();
    assert!(matches!(cycle_err, StorageError::Validation(_)));

    let folders = storage.list_folders(None, false).unwrap();
    assert_eq!(folders.len(), 2);
    let children = storage.list_folders(Some(&root.id), false).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, child.id);

    let blob_sha = "a".repeat(64);
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: blob_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&blob_sha).unwrap(),
            mime_type: "application/json".to_owned(),
            byte_size: 42,
            is_encrypted: false,
            thumb_r2_key: None,
            created_at: 1_250,
        })
        .unwrap();
    assert_eq!(
        storage.get_blob_meta(&blob_sha).unwrap().unwrap().byte_size,
        42
    );

    let target = storage
        .create_item(
            ItemCreate {
                id: Some("01JITEM00000000000000000T1".to_owned()),
                folder_id: Some(root.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Target Paper".to_owned()),
                content_inline: Some("Target body".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: Some(AiIndexStatus::Indexed),
                pinned: None,
                tags: Some(vec!["ml/eval".to_owned()]),
                tag_ids: None,
            },
            "owner",
            1_300,
        )
        .unwrap();
    assert_eq!(target.tags.len(), 1);
    assert_eq!(target.tags[0].name, "ml/eval");

    let source = storage
        .create_item(
            ItemCreate {
                id: Some("01JITEM00000000000000000S1".to_owned()),
                folder_id: Some(child.id.clone()),
                kind: ItemKind::Json,
                mime_type: None,
                title: Some("Experiment".to_owned()),
                content_inline: Some("{\"score\":0.95}".to_owned()),
                blob_sha256: Some(blob_sha.clone()),
                metadata: Some(json!({"run": 1})),
                extracted_text: Some("Experiment summary".to_owned()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: Some(vec!["ml/eval".to_owned(), "notes".to_owned()]),
                tag_ids: None,
            },
            "mcp:claude",
            1_400,
        )
        .unwrap();
    assert_eq!(source.item.revision, 1);
    assert_eq!(source.item.blob_url, Some(format!("/v1/blobs/{blob_sha}")));

    storage
        .set_item_links(
            &source.item.id,
            &[ItemLink {
                source_item_id: source.item.id.clone(),
                target_item_id: target.item.id.clone(),
                link_type: LinkType::Reference,
                context_snippet: Some("See [[Target Paper]]".to_owned()),
            }],
        )
        .unwrap();

    let target_detail = storage.get_item_detail(&target.item.id).unwrap().unwrap();
    assert_eq!(target_detail.backlinks.len(), 1);
    assert_eq!(target_detail.backlinks[0].source_item_id, source.item.id);
    assert_eq!(target_detail.backlinks[0].item.title, "Experiment");

    let conflict_err = storage
        .patch_item(
            &source.item.id,
            ItemPatch {
                base_revision: 99,
                folder_id: None,
                kind: None,
                mime_type: None,
                title: Some("Stale".to_owned()),
                content_inline: None,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_450,
        )
        .unwrap_err();
    assert!(matches!(
        conflict_err,
        StorageError::RevisionConflict {
            expected: 99,
            actual: 1
        }
    ));

    let patched = storage
        .patch_item(
            &source.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: None,
                kind: None,
                mime_type: None,
                title: Some("Experiment v2".to_owned()),
                content_inline: Some(Some("{\"score\":0.99}".to_owned())),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(true),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_500,
        )
        .unwrap();
    assert_eq!(patched.item.revision, 2);
    assert_eq!(patched.item.title, "Experiment v2");
    assert!(patched.item.pinned);

    let revisions = storage.list_item_revisions(&source.item.id).unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0].revision, 2);
    assert_eq!(revisions[1].revision, 1);

    let restored = storage
        .restore_item_revision(&source.item.id, 1, "owner", 1_600)
        .unwrap();
    assert_eq!(restored.item.revision, 3);
    assert_eq!(restored.item.title, "Experiment");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("{\"score\":0.95}")
    );

    let listed = storage
        .list_items(&ItemFilter {
            tag: Some("notes".to_owned()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, source.item.id);

    let oversize = "x".repeat(MAX_INLINE_CONTENT_BYTES + 1);
    let too_large = storage
        .create_item(
            ItemCreate {
                id: None,
                folder_id: None,
                kind: ItemKind::Plaintext,
                mime_type: None,
                title: Some("Huge".to_owned()),
                content_inline: Some(oversize),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_700,
        )
        .unwrap_err();
    assert!(matches!(too_large, StorageError::Model(_)));

    let cfg1 = storage
        .set_config("keymap.mode", json!("vim"), None, 1_800)
        .unwrap();
    assert_eq!(cfg1.revision, 1);
    assert_eq!(
        storage.get_config("keymap.mode").unwrap().unwrap().value,
        json!("vim")
    );
    let cfg2 = storage
        .set_config("keymap.mode", json!("emacs"), Some(1), 1_900)
        .unwrap();
    assert_eq!(cfg2.revision, 2);
    assert_eq!(storage.list_configs(Some("keymap.")).unwrap().len(), 1);

    assert_eq!(storage.last_synced_seq().unwrap(), 0);
    storage.set_last_synced_seq(42, 2_000).unwrap();
    assert_eq!(storage.last_synced_seq().unwrap(), 42);
}

#[test]
fn cjk_bigram_tokenizer_and_backward_compatible_fts5_queries() {
    assert_eq!(
        extract_cjk_bigrams("深度学习与Rust"),
        vec!["深度", "度学", "学习", "习与"]
    );
    assert_eq!(
        extract_cjk_bigrams("東京スカイツリー"),
        vec!["東京", "京ス", "スカ", "カイ", "イツ", "ツリ"]
    );
    assert_eq!(extract_cjk_bigrams("hello world"), Vec::<String>::new());

    assert_eq!(
        augment_text_with_cjk_bigrams("深度学习"),
        "深度学习 深度 度学 学习"
    );

    assert_eq!(build_fts_match_query("   "), None);
    assert_eq!(
        build_fts_match_query("学习笔记"),
        Some("((\"学习\" AND \"习笔\" AND \"笔记\") OR \"学习笔记\"*)".to_owned())
    );
    assert_eq!(
        build_fts_match_query("中 Rust"),
        Some("\"中\"* AND \"Rust\"".to_owned())
    );
    assert_eq!(
        build_fts_match_query("\"quotes*\" test"),
        Some("\"quotes\" AND \"test\"".to_owned())
    );

    let storage = Storage::open_in_memory().unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("01JCJK00000000000000000001".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("机器学习架构笔记".to_owned()),
                content_inline: Some("基于大语言模型的本地知识库检索增强。".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: Some("日本語テストと한국어검색".to_owned()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["人工智能".to_owned()]),
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();

    storage
        .create_item(
            ItemCreate {
                id: Some("01JCJK00000000000000000002".to_owned()),
                folder_id: None,
                kind: ItemKind::Plaintext,
                mime_type: None,
                title: Some("Unrelated".to_owned()),
                content_inline: Some("Shopping list: milk and coffee".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            2_000,
        )
        .unwrap();

    for q in [
        "学习架构",
        "知识库",
        "日本語",
        "한국어",
        "人工智能",
        "coffee",
    ] {
        let res = storage
            .search_fts(&LocalSearchQuery {
                query: q.to_owned(),
                folder_id: None,
                kinds: Vec::new(),
                tags: Vec::new(),
                date_field: DateFilterField::UpdatedAt,
                date_from: None,
                date_to: None,
                limit: 10,
                offset: 0,
            })
            .unwrap();
        assert_eq!(res.total, 1, "expected 1 hit for query {q}");
    }

    storage
        .delete_item("01JCJK00000000000000000001", false, "owner", 3_000)
        .unwrap();
    let after_delete = storage
        .search_fts(&LocalSearchQuery {
            query: "知识库".to_owned(),
            folder_id: None,
            kinds: Vec::new(),
            tags: Vec::new(),
            date_field: DateFilterField::UpdatedAt,
            date_from: None,
            date_to: None,
            limit: 10,
            offset: 0,
        })
        .unwrap();
    assert_eq!(after_delete.total, 0);
}

#[test]
fn e2ee_vault_fts_isolation_never_leaks_to_persistent_fts() {
    let storage = Storage::open_in_memory().unwrap();
    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("vault-secret-passphrase", &salt).unwrap();

    let vault_item_id = "01JVAULT000000000000000001";
    let secret_title = "Project Polaris Launch Codes";
    let secret_body = "秘密代号北极星密钥在本地内存检索";
    let encrypted = encrypt_inline_item(
        &vmk,
        "key-1",
        vault_item_id,
        secret_title,
        Some(secret_body),
    )
    .unwrap();

    storage
        .create_item(
            ItemCreate {
                id: Some(vault_item_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: encrypted.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&encrypted.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: Some(vec!["vault-secret".to_owned()]),
                tag_ids: None,
            },
            "owner",
            5_000,
        )
        .unwrap();

    assert_eq!(storage.raw_fts_count_for_item(vault_item_id).unwrap(), 0);

    let locked_search = storage
        .search_with_vault(
            &LocalSearchQuery {
                query: "北极星".to_owned(),
                folder_id: None,
                kinds: Vec::new(),
                tags: Vec::new(),
                date_field: DateFilterField::UpdatedAt,
                date_from: None,
                date_to: None,
                limit: 10,
                offset: 0,
            },
            None,
        )
        .unwrap();
    assert_eq!(locked_search.total, 0);

    let locked_cipher_search = storage
        .search_fts(&LocalSearchQuery {
            query: "vault-secret".to_owned(),
            folder_id: None,
            kinds: Vec::new(),
            tags: Vec::new(),
            date_field: DateFilterField::UpdatedAt,
            date_from: None,
            date_to: None,
            limit: 10,
            offset: 0,
        })
        .unwrap();
    assert_eq!(locked_cipher_search.total, 0);

    let vault_index = VaultSearchIndex::unlock_from_storage(&storage, &vmk).unwrap();
    assert_eq!(vault_index.len().unwrap(), 1);

    let unlocked_cjk = storage
        .search_with_vault(
            &LocalSearchQuery {
                query: "北极星".to_owned(),
                folder_id: None,
                kinds: Vec::new(),
                tags: Vec::new(),
                date_field: DateFilterField::UpdatedAt,
                date_from: None,
                date_to: None,
                limit: 10,
                offset: 0,
            },
            Some(&vault_index),
        )
        .unwrap();
    assert_eq!(unlocked_cjk.total, 1);
    assert_eq!(unlocked_cjk.results[0].item_id, vault_item_id);
    assert_eq!(unlocked_cjk.results[0].title, secret_title);
    assert_eq!(
        unlocked_cjk.results[0].encryption_mode,
        EncryptionMode::E2eeV1
    );

    let unlocked_title = storage
        .search_with_vault(
            &LocalSearchQuery {
                query: "Polaris".to_owned(),
                folder_id: None,
                kinds: Vec::new(),
                tags: Vec::new(),
                date_field: DateFilterField::UpdatedAt,
                date_from: None,
                date_to: None,
                limit: 10,
                offset: 0,
            },
            Some(&vault_index),
        )
        .unwrap();
    assert_eq!(unlocked_title.total, 1);

    assert_eq!(storage.raw_fts_count_for_item(vault_item_id).unwrap(), 0);
    vault_index.lock();
}

#[test]
fn mutation_outbox_fifo_ordering_ack_retry_and_recovery() {
    let storage = Storage::open_in_memory().unwrap();

    for i in 1..=3 {
        let entry = storage
            .enqueue_outbox(
                &PushMutation {
                    client_mutation_id: format!("mut-{i}"),
                    entity_type: SyncEntityType::Item,
                    entity_id: Some(format!("item-{i}")),
                    op: SyncOp::Upsert,
                    base_revision: Some(i as u64),
                    permanent: None,
                    data: Some(json!({"title": format!("Title {i}")})),
                    payload: None,
                },
                1_000 + i,
            )
            .unwrap();
        assert_eq!(entry.status, OutboxStatus::Pending);
    }

    let dup_err = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-1".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: None,
                payload: None,
            },
            1_010,
        )
        .unwrap_err();
    assert!(matches!(dup_err, StorageError::DuplicateMutationId(_)));

    assert_eq!(storage.count_outbox_pending().unwrap(), 3);
    let batch = storage.peek_outbox(2, 1_010).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0].client_mutation_id, "mut-1");
    assert_eq!(batch[1].client_mutation_id, "mut-2");

    let ids: Vec<i64> = batch.iter().map(|e| e.id).collect();
    assert_eq!(storage.mark_outbox_in_flight(&ids, 1_020).unwrap(), 2);

    let next_peek = storage.peek_outbox(10, 1_020).unwrap();
    assert_eq!(next_peek.len(), 1);
    assert_eq!(next_peek[0].client_mutation_id, "mut-3");

    assert!(storage.mark_outbox_acked("mut-1", 1_030).unwrap());
    let acked = storage.get_outbox_entry("mut-1").unwrap().unwrap();
    assert_eq!(acked.status, OutboxStatus::Acked);

    let delay = exponential_backoff_ms(0, 500, 30_000);
    assert_eq!(delay, 500);
    assert_eq!(exponential_backoff_ms(3, 500, 30_000), 4_000);

    let retried = storage
        .mark_outbox_retry("mut-2", "network timeout", 1_040, delay)
        .unwrap();
    assert_eq!(retried.status, OutboxStatus::Pending);
    assert_eq!(retried.attempt_count, 1);
    assert_eq!(retried.next_retry_at, 1_540);
    assert_eq!(retried.last_error.as_deref(), Some("network timeout"));

    let before_retry = storage.peek_outbox(10, 1_200).unwrap();
    assert_eq!(
        before_retry
            .iter()
            .map(|e| e.client_mutation_id.as_str())
            .collect::<Vec<_>>(),
        vec!["mut-3"]
    );

    let after_retry = storage.peek_outbox(10, 1_600).unwrap();
    assert_eq!(
        after_retry
            .iter()
            .map(|e| e.client_mutation_id.as_str())
            .collect::<Vec<_>>(),
        vec!["mut-2", "mut-3"]
    );

    storage
        .mark_outbox_in_flight(&[after_retry[1].id], 1_650)
        .unwrap();
    assert_eq!(storage.requeue_in_flight(1_700).unwrap(), 1);
    assert_eq!(
        storage.get_outbox_entry("mut-3").unwrap().unwrap().status,
        OutboxStatus::Pending
    );

    let failed = storage
        .mark_outbox_failed("mut-3", "409 conflict", 1_750)
        .unwrap();
    assert_eq!(failed.status, OutboxStatus::Failed);
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    assert_eq!(storage.prune_acked_outbox(None).unwrap(), 1);
    assert!(storage.get_outbox_entry("mut-1").unwrap().is_none());
}

#[test]
fn r2_blob_cache_lru_eviction_and_pinning() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("meta.db")).unwrap();
    let cache = BlobCache::new(dir.path().join("blobs"), 100).unwrap();

    let b1 = vec![1u8; 40];
    let b2 = vec![2u8; 40];
    let b3 = vec![3u8; 40];

    let e1 = cache.put(&storage, None, &b1, false, 100).unwrap();
    let e2 = cache.put(&storage, None, &b2, true, 200).unwrap();
    assert_eq!(cache.stats(&storage).unwrap().total_bytes, 80);

    let wrong_sha = "0".repeat(64);
    let mismatch = cache.put(&storage, Some(&wrong_sha), &b3, false, 250);
    assert!(matches!(mismatch, Err(StorageError::Sha256Mismatch { .. })));

    let e3 = cache.put(&storage, None, &b3, false, 300).unwrap();
    let stats = cache.stats(&storage).unwrap();
    assert_eq!(stats.total_bytes, 80);
    assert!(cache.get(&storage, &e1.sha256, 350).unwrap().is_none());
    assert!(!cache.blob_path(&e1.sha256).unwrap().exists());
    assert_eq!(cache.get(&storage, &e2.sha256, 360).unwrap().unwrap(), b2);
    assert_eq!(cache.get(&storage, &e3.sha256, 370).unwrap().unwrap(), b3);

    let b4 = vec![4u8; 40];
    let e4 = cache.put(&storage, None, &b4, false, 400).unwrap();
    assert!(cache.get(&storage, &e3.sha256, 410).unwrap().is_none());
    assert_eq!(cache.get(&storage, &e2.sha256, 420).unwrap().unwrap(), b2);
    assert_eq!(cache.get(&storage, &e4.sha256, 430).unwrap().unwrap(), b4);

    assert!(cache.pin(&storage, &e2.sha256, false).unwrap());
    let b5 = vec![5u8; 40];
    let e5 = cache.put(&storage, None, &b5, false, 500).unwrap();
    assert!(cache.get(&storage, &e2.sha256, 510).unwrap().is_none());
    assert_eq!(cache.get(&storage, &e4.sha256, 520).unwrap().unwrap(), b4);
    assert_eq!(cache.get(&storage, &e5.sha256, 530).unwrap().unwrap(), b5);

    let oversized = vec![9u8; 101];
    let err = cache
        .put(&storage, None, &oversized, false, 600)
        .unwrap_err();
    assert!(matches!(err, StorageError::CacheBudgetExceeded { .. }));
}

#[test]
fn search_filters_tag_deletion_sync_upsert_and_transition_to_vault() {
    let storage = Storage::open_in_memory().unwrap();

    let tag = storage
        .create_tag(Some("01JTAG00000000000000000001"), "alpha", None, 100)
        .unwrap();
    let folder = storage
        .create_folder(
            FolderCreate {
                id: Some("01JFLD00000000000000000010".to_owned()),
                parent_id: None,
                name: "Inbox".to_owned(),
                icon: None,
                sort_order: None,
                is_vault: None,
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();

    let created = storage
        .create_item(
            ItemCreate {
                id: Some("01JITEM0000000000000000010".to_owned()),
                folder_id: Some(folder.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Sync Replica Note".to_owned()),
                content_inline: Some("Local search with filters".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: Some(vec![tag.id.clone()]),
            },
            "owner",
            200,
        )
        .unwrap();

    let mut q = LocalSearchQuery::new("filters");
    q.folder_id = Some(folder.id.clone());
    q.kinds = vec![ItemKind::Markdown];
    q.tags = vec!["alpha".to_owned()];
    q.date_from = Some(150);
    q.date_to = Some(250);
    assert_eq!(storage.search_fts(&q).unwrap().total, 1);

    let mut tag_q = LocalSearchQuery::new("alpha");
    assert_eq!(storage.search_fts(&tag_q).unwrap().total, 1);
    storage.delete_tag(&tag.id, false, 300).unwrap();
    assert_eq!(storage.search_fts(&tag_q).unwrap().total, 0);

    tag_q.query = "Local".to_owned();
    assert_eq!(storage.search_fts(&tag_q).unwrap().total, 1);

    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("passphrase", &salt).unwrap();
    let encrypted = encrypt_inline_item(
        &vmk,
        "k1",
        &created.item.id,
        "Sync Replica Note",
        Some("Local search with filters"),
    )
    .unwrap();

    storage
        .patch_item(
            &created.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: None,
                kind: None,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: Some(encrypted.content_inline),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(
                    serde_json::to_value(&encrypted.encryption_meta).unwrap(),
                )),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            400,
        )
        .unwrap();

    assert_eq!(storage.raw_fts_count_for_item(&created.item.id).unwrap(), 0);
    assert_eq!(storage.search_fts(&tag_q).unwrap().total, 0);

    let mut vault_idx = VaultSearchIndex::unlock_from_storage(&storage, &vmk).unwrap();
    assert_eq!(
        storage
            .search_with_vault(&tag_q, Some(&vault_idx))
            .unwrap()
            .total,
        1
    );
    vault_idx.remove_item(&created.item.id).unwrap();
    assert!(vault_idx.is_empty().unwrap());

    let mut synced_item = created.item;
    synced_item.title = "Updated via Sync".to_owned();
    synced_item.content_inline = Some("Synced plaintext body".to_owned());
    synced_item.encryption_mode = EncryptionMode::None;
    synced_item.encryption_meta = None;
    synced_item.revision = 5;
    synced_item.updated_at = 500;
    storage.upsert_item(&synced_item, &[], &[]).unwrap();
    assert_eq!(storage.raw_fts_count_for_item(&synced_item.id).unwrap(), 1);
    assert_eq!(
        storage
            .search_fts(&LocalSearchQuery::new("Synced"))
            .unwrap()
            .total,
        1
    );

    assert!(!storage.delete_config("nonexistent").unwrap());
    storage.delete_folder(&folder.id, false, 600).unwrap();
    assert!(storage.list_folders(None, false).unwrap().is_empty());
}

#[test]
fn blob_cache_get_path_remove_and_missing_disk_file_recovery() {
    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("meta.db")).unwrap();
    let cache = BlobCache::new(dir.path().join("blobs"), 200).unwrap();

    let bytes = b"hello blob bytes".to_vec();
    let entry = cache.put(&storage, None, &bytes, false, 100).unwrap();
    let path = cache
        .get_path(&storage, &entry.sha256, 200)
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(cache.list_entries(&storage).unwrap().len(), 1);

    std::fs::remove_file(&path).unwrap();
    assert!(cache.get(&storage, &entry.sha256, 300).unwrap().is_none());
    assert!(cache.list_entries(&storage).unwrap().is_empty());

    let entry2 = cache
        .put(&storage, None, b"second blob", true, 400)
        .unwrap();
    assert!(cache.remove(&storage, &entry2.sha256).unwrap());
    assert!(!cache.blob_path(&entry2.sha256).unwrap().exists());
    assert_eq!(cache.stats(&storage).unwrap().entry_count, 0);
}

#[test]
fn reviving_soft_deleted_tag_via_item_reindexes_existing_items() {
    let storage = Storage::open_in_memory().unwrap();

    let item1 = storage
        .create_item(
            ItemCreate {
                id: Some("01JREVIVE00000000000000001".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Existing Tagged Note".to_owned()),
                content_inline: Some("Body one".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["revive-alpha".to_owned()]),
                tag_ids: None,
            },
            "owner",
            100,
        )
        .unwrap();
    let tag_alpha_id = item1.tags[0].id.clone();

    let item3 = storage
        .create_item(
            ItemCreate {
                id: Some("01JREVIVE00000000000000003".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Existing Beta Note".to_owned()),
                content_inline: Some("Body three".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["revive-beta".to_owned()]),
                tag_ids: None,
            },
            "owner",
            110,
        )
        .unwrap();
    let tag_beta_id = item3.tags[0].id.clone();

    assert_eq!(
        storage
            .search_fts(&LocalSearchQuery::new("revive-alpha"))
            .unwrap()
            .total,
        1
    );

    storage.delete_tag(&tag_alpha_id, false, 200).unwrap();
    storage.delete_tag(&tag_beta_id, false, 200).unwrap();

    assert_eq!(
        storage
            .search_fts(&LocalSearchQuery::new("revive-alpha"))
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        storage
            .search_fts(&LocalSearchQuery::new("revive-beta"))
            .unwrap()
            .total,
        0
    );

    let item2 = storage
        .create_item(
            ItemCreate {
                id: Some("01JREVIVE00000000000000002".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("New Note Reviving Alpha".to_owned()),
                content_inline: Some("Body two".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["revive-alpha".to_owned()]),
                tag_ids: None,
            },
            "owner",
            300,
        )
        .unwrap();
    assert_eq!(item2.tags[0].id, tag_alpha_id);

    let alpha_hits = storage
        .search_fts(&LocalSearchQuery::new("revive-alpha"))
        .unwrap();
    assert_eq!(alpha_hits.total, 2);
    let alpha_ids: Vec<&str> = alpha_hits
        .results
        .iter()
        .map(|h| h.item_id.as_str())
        .collect();
    assert!(alpha_ids.contains(&item1.item.id.as_str()));
    assert!(alpha_ids.contains(&item2.item.id.as_str()));

    let item4 = storage
        .create_item(
            ItemCreate {
                id: Some("01JREVIVE00000000000000004".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Patched Note Reviving Beta".to_owned()),
                content_inline: Some("Body four".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            350,
        )
        .unwrap();

    storage
        .patch_item(
            &item4.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: None,
                kind: None,
                mime_type: None,
                title: None,
                content_inline: None,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["revive-beta".to_owned()]),
                tag_ids: None,
            },
            "owner",
            400,
        )
        .unwrap();

    let beta_hits = storage
        .search_fts(&LocalSearchQuery::new("revive-beta"))
        .unwrap();
    assert_eq!(beta_hits.total, 2);
    let beta_ids: Vec<&str> = beta_hits
        .results
        .iter()
        .map(|h| h.item_id.as_str())
        .collect();
    assert!(beta_ids.contains(&item3.item.id.as_str()));
    assert!(beta_ids.contains(&item4.item.id.as_str()));
}

#[test]
fn search_with_vault_filters_by_tag_id_and_name_consistently() {
    let storage = Storage::open_in_memory().unwrap();
    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("tag-filter-passphrase", &salt).unwrap();

    let tag_alpha = storage
        .create_tag(Some("01JTAGFLT00000000000000001"), "alpha-vault", None, 100)
        .unwrap();
    let tag_beta = storage
        .create_tag(Some("01JTAGFLT00000000000000002"), "beta-vault", None, 100)
        .unwrap();
    let tag_gone = storage
        .create_tag(Some("01JTAGFLT00000000000000003"), "gone-vault", None, 100)
        .unwrap();

    let plain_id = "01JITMFLT00000000000000001";
    storage
        .create_item(
            ItemCreate {
                id: Some(plain_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Shared Filter Target Plain".to_owned()),
                content_inline: Some("Vault tag filter parity".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: Some(vec![
                    tag_alpha.id.clone(),
                    tag_beta.id.clone(),
                    tag_gone.id.clone(),
                ]),
            },
            "owner",
            200,
        )
        .unwrap();

    let vault_id = "01JITMFLT00000000000000002";
    let encrypted = encrypt_inline_item(
        &vmk,
        "k1",
        vault_id,
        "Shared Filter Target Vault",
        Some("Vault tag filter parity"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some(vault_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: encrypted.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&encrypted.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: Some(vec![
                    tag_alpha.id.clone(),
                    tag_beta.id.clone(),
                    tag_gone.id.clone(),
                ]),
            },
            "owner",
            210,
        )
        .unwrap();

    storage.delete_tag(&tag_gone.id, false, 250).unwrap();

    let vault_idx = VaultSearchIndex::unlock_from_storage(&storage, &vmk).unwrap();

    let mut by_id = LocalSearchQuery::new("parity");
    by_id.tags = vec![tag_alpha.id.clone()];
    let by_id_res = storage.search_with_vault(&by_id, Some(&vault_idx)).unwrap();
    assert_eq!(by_id_res.total, 2);
    for hit in &by_id_res.results {
        assert_eq!(
            hit.tags,
            vec!["alpha-vault".to_owned(), "beta-vault".to_owned()]
        );
    }

    let mut by_mixed = LocalSearchQuery::new("parity");
    by_mixed.tags = vec![tag_alpha.id.clone(), "beta-vault".to_owned()];
    let by_mixed_res = storage
        .search_with_vault(&by_mixed, Some(&vault_idx))
        .unwrap();
    assert_eq!(by_mixed_res.total, 2);

    let vault_only_by_id = vault_idx.search(&by_id).unwrap();
    assert_eq!(vault_only_by_id.total, 1);
    assert_eq!(vault_only_by_id.results[0].item_id, vault_id);
    assert_eq!(
        vault_only_by_id.results[0].tags,
        vec!["alpha-vault".to_owned(), "beta-vault".to_owned()]
    );

    let mut by_deleted_id = LocalSearchQuery::new("parity");
    by_deleted_id.tags = vec![tag_gone.id.clone()];
    assert_eq!(
        storage
            .search_with_vault(&by_deleted_id, Some(&vault_idx))
            .unwrap()
            .total,
        0
    );
}

#[test]
fn trailing_cjk_single_char_search_succeeds_while_preserving_bigram_compat() {
    assert_eq!(
        extract_cjk_bigrams("中文筆記"),
        vec!["中文", "文筆", "筆記"]
    );
    assert_eq!(
        augment_text_with_cjk_bigrams("中文筆記"),
        "中文筆記 中文 文筆 筆記"
    );
    assert_eq!(
        augment_text_with_cjk_bigrams("日本語テスト"),
        "日本語テスト 日本 本語 語テ テス スト"
    );
    assert_eq!(
        extract_cjk_fts_tokens("中文筆記"),
        vec!["中文", "文筆", "筆記", "記"]
    );
    assert_eq!(
        augment_text_for_fts("日本語テスト"),
        "日本語テスト 日本 本語 語テ テス スト ト"
    );
    assert_eq!(augment_text_for_fts("Rust記"), "Rust記 記");
    assert_eq!(
        build_fts_match_query("中文筆記"),
        Some("((\"中文\" AND \"文筆\" AND \"筆記\") OR \"中文筆記\"*)".to_owned())
    );
    assert_eq!(build_fts_match_query("記"), Some("\"記\"*".to_owned()));

    let storage = Storage::open_in_memory().unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("01JTRLCJK00000000000000001".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("中文筆記".to_owned()),
                content_inline: Some("日本語テスト and Rust記".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: Some("한국어검색".to_owned()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: Some(vec!["標籤".to_owned()]),
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();

    for q in [
        "記",
        "ト",
        "색",
        "籤",
        "中文",
        "筆記",
        "テスト",
        "검색",
        "標籤",
    ] {
        let res = storage.search_fts(&LocalSearchQuery::new(q)).unwrap();
        assert_eq!(res.total, 1, "expected 1 persistent hit for query {q}");
    }
    for miss in ["龙", "記筆"] {
        let res = storage.search_fts(&LocalSearchQuery::new(miss)).unwrap();
        assert_eq!(res.total, 0, "expected 0 persistent hits for query {miss}");
    }

    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("trailing-cjk-vault", &salt).unwrap();
    let vault_item_id = "01JTRLCJK00000000000000002";
    let encrypted =
        encrypt_inline_item(&vmk, "k1", vault_item_id, "秘密筆記", Some("日本語テスト")).unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some(vault_item_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: encrypted.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&encrypted.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            2_000,
        )
        .unwrap();

    assert_eq!(storage.raw_fts_count_for_item(vault_item_id).unwrap(), 0);
    let vault_idx = VaultSearchIndex::unlock_from_storage(&storage, &vmk).unwrap();

    let hit_gi = storage
        .search_with_vault(&LocalSearchQuery::new("記"), Some(&vault_idx))
        .unwrap();
    assert_eq!(hit_gi.total, 2);
    let hit_to = storage
        .search_with_vault(&LocalSearchQuery::new("ト"), Some(&vault_idx))
        .unwrap();
    assert_eq!(hit_to.total, 2);
    let hit_secret = storage
        .search_with_vault(&LocalSearchQuery::new("秘密筆記"), Some(&vault_idx))
        .unwrap();
    assert_eq!(hit_secret.total, 1);
    assert_eq!(hit_secret.results[0].item_id, vault_item_id);
}

#[test]
fn reopening_legacy_fts_db_backfills_trailing_cjk_tokens_without_leaking_encrypted_or_deleted() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_fts.db");

    let active_item_id = "01JLEGACYCJK00000000000001";
    let deleted_item_id = "01JLEGACYCJK00000000000002";
    let encrypted_item_id = "01JLEGACYCJK00000000000003";

    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("legacy-backfill-vault", &salt).unwrap();

    {
        let storage = Storage::open(&db_path).unwrap();
        storage
            .create_item(
                ItemCreate {
                    id: Some(active_item_id.to_owned()),
                    folder_id: None,
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some("中文筆記".to_owned()),
                    content_inline: Some("日本語テスト and Rust記".to_owned()),
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: Some("한국어검색".to_owned()),
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: None,
                    tags: Some(vec!["標籤".to_owned(), "舊籤".to_owned()]),
                    tag_ids: None,
                },
                "owner",
                1_000,
            )
            .unwrap();
        let gone_tag = storage.get_tag_by_name("舊籤").unwrap().unwrap();
        storage.delete_tag(&gone_tag.id, false, 1_500).unwrap();

        storage
            .create_item(
                ItemCreate {
                    id: Some(deleted_item_id.to_owned()),
                    folder_id: None,
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some("已刪除筆記".to_owned()),
                    content_inline: Some("已刪除內容".to_owned()),
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                },
                "owner",
                2_000,
            )
            .unwrap();
        storage
            .delete_item(deleted_item_id, false, "owner", 2_500)
            .unwrap();

        let encrypted =
            encrypt_inline_item(&vmk, "k1", encrypted_item_id, "秘密筆記", Some("秘密內容"))
                .unwrap();
        storage
            .create_item(
                ItemCreate {
                    id: Some(encrypted_item_id.to_owned()),
                    folder_id: None,
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                    content_inline: encrypted.content_inline,
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::E2eeV1,
                    encryption_meta: Some(
                        serde_json::to_value(&encrypted.encryption_meta).unwrap(),
                    ),
                    ai_index_status: Some(AiIndexStatus::Disabled),
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                },
                "owner",
                3_000,
            )
            .unwrap();
    }

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM schema_migrations WHERE version > 1", [])
            .unwrap();
        conn.execute("DELETE FROM items_fts", []).unwrap();
        conn.execute(
            "INSERT INTO items_fts (item_id, title, content, extracted_text, tags)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                active_item_id,
                augment_text_with_cjk_bigrams("中文筆記"),
                augment_text_with_cjk_bigrams("日本語テスト and Rust記"),
                augment_text_with_cjk_bigrams("한국어검색"),
                augment_text_with_cjk_bigrams("標籤"),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items_fts (item_id, title, content, extracted_text, tags)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                deleted_item_id,
                augment_text_with_cjk_bigrams("已刪除筆記"),
                augment_text_with_cjk_bigrams("已刪除內容"),
                "",
                "",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items_fts (item_id, title, content, extracted_text, tags)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![encrypted_item_id, "秘密筆記", "秘密內容", "", ""],
        )
        .unwrap();

        let pre_gi: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM items_fts WHERE items_fts MATCH ?1",
                [build_fts_match_query("記").unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pre_gi, 0);
        let pre_bigram: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM items_fts WHERE items_fts MATCH ?1",
                [build_fts_match_query("筆記").unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pre_bigram, 2);
    }

    {
        let reopened = Storage::open(&db_path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 2);
        assert_eq!(reopened.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);

        for q in [
            "記",
            "ト",
            "색",
            "籤",
            "中文",
            "筆記",
            "テスト",
            "검색",
            "標籤",
        ] {
            let res = reopened.search_fts(&LocalSearchQuery::new(q)).unwrap();
            assert_eq!(res.total, 1, "expected 1 backfilled hit for query {q}");
            assert_eq!(res.results[0].item_id, active_item_id);
        }

        for isolated in ["舊籤", "已刪除", "除", "秘密"] {
            let res = reopened
                .search_fts(&LocalSearchQuery::new(isolated))
                .unwrap();
            assert_eq!(res.total, 0, "expected 0 persistent hits for {isolated}");
        }

        assert_eq!(reopened.raw_fts_count_for_item(active_item_id).unwrap(), 1);
        assert_eq!(reopened.raw_fts_count_for_item(deleted_item_id).unwrap(), 0);
        assert_eq!(
            reopened.raw_fts_count_for_item(encrypted_item_id).unwrap(),
            0
        );
    }

    let reopened_again = Storage::open(&db_path).unwrap();
    assert_eq!(
        reopened_again.schema_version().unwrap(),
        CURRENT_SCHEMA_VERSION
    );
    assert_eq!(
        reopened_again
            .raw_fts_count_for_item(active_item_id)
            .unwrap(),
        1
    );
    let persistent_gi = reopened_again
        .search_fts(&LocalSearchQuery::new("記"))
        .unwrap();
    assert_eq!(persistent_gi.total, 1);
    assert_eq!(persistent_gi.results[0].item_id, active_item_id);

    let vault_idx = VaultSearchIndex::unlock_from_storage(&reopened_again, &vmk).unwrap();
    let combined_gi = reopened_again
        .search_with_vault(&LocalSearchQuery::new("記"), Some(&vault_idx))
        .unwrap();
    assert_eq!(combined_gi.total, 2);
}

#[test]
fn search_with_vault_preserves_exact_totals_and_pagination_above_10000_matches() {
    let storage = Storage::open_in_memory().unwrap();
    let persistent_count = 10_050usize;
    for i in 0..persistent_count {
        storage
            .create_item(
                ItemCreate {
                    id: Some(format!("01JPERSIST{i:016}")),
                    folder_id: None,
                    kind: ItemKind::Plaintext,
                    mime_type: None,
                    title: Some(format!("Persistent Match {i:05}")),
                    content_inline: Some("paginationbenchmarktoken".to_owned()),
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                },
                "owner",
                1_000_000 + i as i64,
            )
            .unwrap();
    }

    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("pagination-vault", &salt).unwrap();
    let mut vault_idx = VaultSearchIndex::new().unwrap();
    let vault_count = 10usize;
    for j in 0..vault_count {
        let item_id = format!("01JVAULTPT{j:016}");
        let ts = if j < 5 {
            2_000_000 + j as i64
        } else {
            500_000 + j as i64
        };
        let item = typica_model::Item {
            id: item_id.clone(),
            folder_id: None,
            kind: ItemKind::Plaintext,
            mime_type: "text/plain".to_owned(),
            title: ENCRYPTED_TITLE_PLACEHOLDER.to_owned(),
            content_inline: None,
            blob_sha256: None,
            blob_url: None,
            byte_size: 0,
            metadata: json!({}),
            extracted_text: None,
            encryption_mode: EncryptionMode::E2eeV1,
            encryption_meta: None,
            ai_index_status: AiIndexStatus::Disabled,
            revision: 1,
            pinned: false,
            created_at: ts,
            updated_at: ts,
            deleted_at: None,
        };
        let decrypted = typica_crypto::DecryptedItemData {
            title: format!("Vault Match {j:05}"),
            content_inline: Some("paginationbenchmarktoken".to_owned()),
        };
        vault_idx
            .upsert_decrypted_item(&item, &decrypted, &[])
            .unwrap();
    }

    let expected_total = persistent_count + vault_count;

    let mut q_head = LocalSearchQuery::new("paginationbenchmarktoken");
    q_head.offset = 0;
    q_head.limit = 5;
    let res_head = storage
        .search_with_vault(&q_head, Some(&vault_idx))
        .unwrap();
    assert_eq!(res_head.total, expected_total);
    assert_eq!(res_head.results.len(), 5);
    assert_eq!(
        res_head
            .results
            .iter()
            .map(|h| h.item_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "01JVAULTPT0000000000000004",
            "01JVAULTPT0000000000000003",
            "01JVAULTPT0000000000000002",
            "01JVAULTPT0000000000000001",
            "01JVAULTPT0000000000000000",
        ]
    );

    let mut q_cross = LocalSearchQuery::new("paginationbenchmarktoken");
    q_cross.offset = 10_045;
    q_cross.limit = 15;
    let res_cross = storage
        .search_with_vault(&q_cross, Some(&vault_idx))
        .unwrap();
    assert_eq!(res_cross.total, expected_total);
    assert_eq!(res_cross.results.len(), 15);
    assert_eq!(
        res_cross
            .results
            .iter()
            .map(|h| h.item_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "01JPERSIST0000000000000009",
            "01JPERSIST0000000000000008",
            "01JPERSIST0000000000000007",
            "01JPERSIST0000000000000006",
            "01JPERSIST0000000000000005",
            "01JPERSIST0000000000000004",
            "01JPERSIST0000000000000003",
            "01JPERSIST0000000000000002",
            "01JPERSIST0000000000000001",
            "01JPERSIST0000000000000000",
            "01JVAULTPT0000000000000009",
            "01JVAULTPT0000000000000008",
            "01JVAULTPT0000000000000007",
            "01JVAULTPT0000000000000006",
            "01JVAULTPT0000000000000005",
        ]
    );

    let mut q_zero = LocalSearchQuery::new("paginationbenchmarktoken");
    q_zero.offset = 0;
    q_zero.limit = 0;
    let res_zero = storage
        .search_with_vault(&q_zero, Some(&vault_idx))
        .unwrap();
    assert_eq!(res_zero.total, expected_total);
    assert!(res_zero.results.is_empty());

    let mut q_past = LocalSearchQuery::new("paginationbenchmarktoken");
    q_past.offset = expected_total;
    q_past.limit = 10;
    let res_past = storage
        .search_with_vault(&q_past, Some(&vault_idx))
        .unwrap();
    assert_eq!(res_past.total, expected_total);
    assert!(res_past.results.is_empty());

    drop(vmk);
    let mut big_vault = VaultSearchIndex::new().unwrap();
    let big_vault_count = 10_050usize;
    for k in 0..big_vault_count {
        let item_id = format!("01JBIGVLT0{k:016}");
        let ts = 10_000_000 + k as i64;
        let item = typica_model::Item {
            id: item_id,
            folder_id: None,
            kind: ItemKind::Plaintext,
            mime_type: "text/plain".to_owned(),
            title: ENCRYPTED_TITLE_PLACEHOLDER.to_owned(),
            content_inline: None,
            blob_sha256: None,
            blob_url: None,
            byte_size: 0,
            metadata: json!({}),
            extracted_text: None,
            encryption_mode: EncryptionMode::E2eeV1,
            encryption_meta: None,
            ai_index_status: AiIndexStatus::Disabled,
            revision: 1,
            pinned: false,
            created_at: ts,
            updated_at: ts,
            deleted_at: None,
        };
        let decrypted = typica_crypto::DecryptedItemData {
            title: format!("Big Vault {k:05}"),
            content_inline: Some("vaultonlypaginationtoken".to_owned()),
        };
        big_vault
            .upsert_decrypted_item(&item, &decrypted, &[])
            .unwrap();
    }
    storage
        .create_item(
            ItemCreate {
                id: Some("01JPERSISTLOW0000000000000".to_owned()),
                folder_id: None,
                kind: ItemKind::Plaintext,
                mime_type: None,
                title: Some("Persistent Low".to_owned()),
                content_inline: Some("vaultonlypaginationtoken".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .unwrap();

    let mut q_vault_head = LocalSearchQuery::new("vaultonlypaginationtoken");
    q_vault_head.offset = 0;
    q_vault_head.limit = 5;
    let res_vault_head = storage
        .search_with_vault(&q_vault_head, Some(&big_vault))
        .unwrap();
    assert_eq!(res_vault_head.total, big_vault_count + 1);
    assert_eq!(
        res_vault_head
            .results
            .iter()
            .map(|h| h.item_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "01JPERSISTLOW0000000000000",
            "01JBIGVLT00000000000010049",
            "01JBIGVLT00000000000010048",
            "01JBIGVLT00000000000010047",
            "01JBIGVLT00000000000010046",
        ]
    );

    let mut q_vault_tail = LocalSearchQuery::new("vaultonlypaginationtoken");
    q_vault_tail.offset = 10_045;
    q_vault_tail.limit = 10;
    let res_vault_tail = storage
        .search_with_vault(&q_vault_tail, Some(&big_vault))
        .unwrap();
    assert_eq!(res_vault_tail.total, big_vault_count + 1);
    assert_eq!(
        res_vault_tail
            .results
            .iter()
            .map(|h| h.item_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "01JBIGVLT00000000000000005",
            "01JBIGVLT00000000000000004",
            "01JBIGVLT00000000000000003",
            "01JBIGVLT00000000000000002",
            "01JBIGVLT00000000000000001",
            "01JBIGVLT00000000000000000",
        ]
    );
}

#[test]
fn vault_search_index_rejects_cross_folder_and_unauthenticated_conflict_aliases() {
    let storage = Storage::open_in_memory().unwrap();
    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("cross-folder-vault-pass", &salt).unwrap();

    let folder_a = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-a".to_owned()),
                parent_id: None,
                name: "Folder A".to_owned(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let folder_a_sub = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-a-sub".to_owned()),
                parent_id: Some(Some(folder_a.id.clone())),
                name: "Folder A Sub".to_owned(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let folder_b = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-b".to_owned()),
                parent_id: None,
                name: "Folder B".to_owned(),
                icon: None,
                sort_order: Some(2),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();

    let secret_b_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "item-b-secret",
        "Secret Title B",
        Some("ExfilSecretTokenB991"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-b-secret".to_owned()),
                folder_id: Some(folder_b.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: secret_b_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&secret_b_enc.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .unwrap();

    let orig_a_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "item-a-orig",
        "Orig Title A",
        Some("LegitOrigTokenA111"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-orig".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: orig_a_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&orig_a_enc.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            101,
        )
        .unwrap();

    let same_folder_conflict_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "item-a-orig",
        "Legit Conflict A",
        Some("LegitConflictTokenA222"),
    )
    .unwrap();
    let mut same_folder_meta = same_folder_conflict_enc.encryption_meta.clone();
    same_folder_meta.source_item_id = Some("item-a-orig".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-conflict".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: same_folder_conflict_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: Some(json!({ "conflict_of": "item-a-orig" })),
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&same_folder_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "sync",
            102,
        )
        .unwrap();

    let mut spoof_cross_meta = secret_b_enc.encryption_meta.clone();
    spoof_cross_meta.source_item_id = Some("item-b-secret".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-spoof-cross".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: secret_b_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: Some(json!({ "conflict_of": "item-b-secret" })),
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&spoof_cross_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "sync",
            103,
        )
        .unwrap();

    let mut spoof_parent_meta = orig_a_enc.encryption_meta.clone();
    spoof_parent_meta.source_item_id = Some("item-a-orig".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-sub-spoof-parent".to_owned()),
                folder_id: Some(folder_a_sub.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: orig_a_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&spoof_parent_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "sync",
            104,
        )
        .unwrap();

    let missing_src_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "nonexistent-src-b",
        "Missing Src Title",
        Some("MissingSrcSecretToken333"),
    )
    .unwrap();
    let mut missing_src_meta = missing_src_enc.encryption_meta.clone();
    missing_src_meta.source_item_id = Some("nonexistent-src-b".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-spoof-missing".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: missing_src_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&missing_src_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "sync",
            105,
        )
        .unwrap();

    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-plain".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Plain A".to_owned()),
                content_inline: Some("plain body".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            106,
        )
        .unwrap();
    let plain_spoof_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "item-a-plain",
        "Plain Spoof Title",
        Some("PlainSrcSpoofToken444"),
    )
    .unwrap();
    let mut plain_spoof_meta = plain_spoof_enc.encryption_meta.clone();
    plain_spoof_meta.source_item_id = Some("item-a-plain".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-spoof-plain-src".to_owned()),
                folder_id: Some(folder_a.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: plain_spoof_enc.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&plain_spoof_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "sync",
            107,
        )
        .unwrap();

    let vault_idx = VaultSearchIndex::unlock_from_storage(&storage, &vmk).unwrap();

    let mut q_folder_a = LocalSearchQuery::new("ExfilSecretTokenB991");
    q_folder_a.folder_id = Some(folder_a.id.clone());
    assert_eq!(
        storage
            .search_with_vault(&q_folder_a, Some(&vault_idx))
            .unwrap()
            .total,
        0
    );

    let mut q_sub = LocalSearchQuery::new("LegitOrigTokenA111");
    q_sub.folder_id = Some(folder_a_sub.id.clone());
    assert_eq!(
        storage
            .search_with_vault(&q_sub, Some(&vault_idx))
            .unwrap()
            .total,
        0
    );

    assert_eq!(
        storage
            .search_with_vault(
                &LocalSearchQuery::new("MissingSrcSecretToken333"),
                Some(&vault_idx)
            )
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        storage
            .search_with_vault(
                &LocalSearchQuery::new("PlainSrcSpoofToken444"),
                Some(&vault_idx)
            )
            .unwrap()
            .total,
        0
    );

    let legit_conflict_hits = storage
        .search_with_vault(
            &LocalSearchQuery::new("LegitConflictTokenA222"),
            Some(&vault_idx),
        )
        .unwrap();
    assert_eq!(legit_conflict_hits.total, 1);
    assert_eq!(legit_conflict_hits.results[0].item_id, "item-a-conflict");

    let mut allowed_a = HashSet::new();
    allowed_a.insert(folder_a.id.clone());
    let scoped_idx =
        VaultSearchIndex::unlock_from_storage_in_scope(&storage, &vmk, Some(&allowed_a)).unwrap();
    assert_eq!(
        storage
            .search_with_vault(&q_folder_a, Some(&scoped_idx))
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        storage
            .search_with_vault(
                &LocalSearchQuery::new("LegitConflictTokenA222"),
                Some(&scoped_idx),
            )
            .unwrap()
            .total,
        1
    );

    let spoof_cross_item = storage.get_item("item-a-spoof-cross").unwrap().unwrap();
    assert!(matches!(
        storage.decrypt_e2ee_inline_item(&vmk, &spoof_cross_item, None),
        Err(StorageError::Unauthorized(_))
    ));
    assert!(matches!(
        storage.decrypt_e2ee_inline_item(&vmk, &spoof_cross_item, Some(&allowed_a)),
        Err(StorageError::Unauthorized(_))
    ));
    let spoof_missing_item = storage.get_item("item-a-spoof-missing").unwrap().unwrap();
    assert!(matches!(
        storage.decrypt_e2ee_inline_item(&vmk, &spoof_missing_item, None),
        Err(StorageError::Unauthorized(_))
    ));
    let legit_conflict_item = storage.get_item("item-a-conflict").unwrap().unwrap();
    assert_eq!(
        storage
            .decrypt_e2ee_inline_item(&vmk, &legit_conflict_item, Some(&allowed_a))
            .unwrap()
            .title,
        "Legit Conflict A"
    );

    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    assert!(
        !storage
            .rekey_verified_conflict_copy(&vmk, "item-a-spoof-cross")
            .unwrap()
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    assert!(
        !storage
            .rekey_verified_conflict_copy(&vmk, "item-a-spoof-missing")
            .unwrap()
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    assert!(
        storage
            .rekey_verified_conflict_copy(&vmk, "item-a-conflict")
            .unwrap()
    );
    let rekeyed_item = storage.get_item("item-a-conflict").unwrap().unwrap();
    assert_eq!(rekeyed_item.revision, 2);
    assert_eq!(
        rekeyed_item
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id")),
        None
    );
    let revisions = storage.list_item_revisions("item-a-conflict").unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0].revision, 2);
    assert_eq!(revisions[0].content_inline, rekeyed_item.content_inline);
    assert_eq!(revisions[0].encryption_meta, rekeyed_item.encryption_meta);
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    let queued = storage.peek_outbox(10, i64::MAX).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].entity_type, SyncEntityType::Item);
    assert_eq!(queued[0].entity_id.as_deref(), Some("item-a-conflict"));
    assert_eq!(queued[0].op, SyncOp::Upsert);
    assert_eq!(queued[0].base_revision, Some(1));
    let queued_data = queued[0].data.as_ref().unwrap();
    assert_eq!(
        queued_data["content_inline"].as_str(),
        rekeyed_item.content_inline.as_deref()
    );
    assert_eq!(
        queued_data["encryption_meta"],
        rekeyed_item.encryption_meta.clone().unwrap()
    );
    assert!(
        queued_data["encryption_meta"]
            .get("source_item_id")
            .is_none()
    );
    assert!(
        !storage
            .rekey_verified_conflict_copy(&vmk, "item-a-conflict")
            .unwrap()
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    storage
        .delete_item("item-a-orig", true, "owner", 108)
        .unwrap();
    let idx_after_delete =
        VaultSearchIndex::unlock_from_storage_in_scope(&storage, &vmk, Some(&allowed_a)).unwrap();
    assert_eq!(
        storage
            .search_with_vault(
                &LocalSearchQuery::new("LegitConflictTokenA222"),
                Some(&idx_after_delete),
            )
            .unwrap()
            .total,
        1
    );
}

#[test]
fn rotate_vault_key_and_credentials_is_atomic_on_sql_failure() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("rotate-atomic.db");
    let storage = Storage::open(&db_path).unwrap();

    let old_bundle = setup_vault_credentials("old-pass-123", KdfParams::interactive()).unwrap();
    let new_bundle = setup_vault_credentials("new-pass-456", KdfParams::interactive()).unwrap();

    storage
        .set_sync_state("vault_kdf_salt", &old_bundle.vault_kdf_salt, 10)
        .unwrap();
    storage
        .set_sync_state("vault_key_check", &old_bundle.vault_key_check, 10)
        .unwrap();
    storage
        .set_sync_state(
            "vault_wrapped_vmk_recovery",
            &old_bundle.wrapped_vmk_by_recovery,
            10,
        )
        .unwrap();

    let active_id = "01JROTATEACTIVE0000000001";
    let enc_active = encrypt_inline_item(
        &old_bundle.vmk,
        "vk_1",
        active_id,
        "Active Secret",
        Some("Active Body"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some(active_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc_active.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_active.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            20,
        )
        .unwrap();

    let deleted_id = "01JROTATEDEL0000000000002";
    let enc_deleted = encrypt_inline_item(
        &old_bundle.vmk,
        "vk_1",
        deleted_id,
        "Deleted Secret",
        Some("Deleted Body"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some(deleted_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc_deleted.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_deleted.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            25,
        )
        .unwrap();
    storage.delete_item(deleted_id, false, "owner", 30).unwrap();

    let active_before = storage.get_item(active_id).unwrap().unwrap();
    let deleted_before = storage.get_item(deleted_id).unwrap().unwrap();
    let deleted_revs_before = storage.list_item_revisions(deleted_id).unwrap();

    {
        let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
        raw_conn
            .execute_batch(
                "CREATE TRIGGER fail_sync_state_update
                 BEFORE UPDATE ON sync_state
                 BEGIN
                     SELECT RAISE(ABORT, 'simulated crash');
                 END;",
            )
            .unwrap();
    }

    let err = storage
        .rotate_vault_key_and_credentials(
            &old_bundle.vmk,
            &new_bundle.vmk,
            &[
                ("vault_kdf_salt", &new_bundle.vault_kdf_salt),
                ("vault_key_check", &new_bundle.vault_key_check),
                (
                    "vault_wrapped_vmk_recovery",
                    &new_bundle.wrapped_vmk_by_recovery,
                ),
            ],
            "owner",
            40,
        )
        .unwrap_err();
    assert!(matches!(err, StorageError::Sqlite(_)));

    assert_eq!(
        storage.get_sync_state("vault_kdf_salt").unwrap().as_deref(),
        Some(old_bundle.vault_kdf_salt.as_str())
    );
    assert_eq!(
        storage
            .get_sync_state("vault_key_check")
            .unwrap()
            .as_deref(),
        Some(old_bundle.vault_key_check.as_str())
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    let active_after = storage.get_item(active_id).unwrap().unwrap();
    assert_eq!(active_after.revision, active_before.revision);
    assert_eq!(active_after.encryption_meta, active_before.encryption_meta);
    let deleted_after = storage.get_item(deleted_id).unwrap().unwrap();
    assert_eq!(
        deleted_after.encryption_meta,
        deleted_before.encryption_meta
    );
    assert_eq!(
        storage.list_item_revisions(deleted_id).unwrap(),
        deleted_revs_before
    );

    {
        let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
        raw_conn
            .execute_batch("DROP TRIGGER fail_sync_state_update;")
            .unwrap();
    }

    let count = storage
        .rotate_vault_key_and_credentials(
            &old_bundle.vmk,
            &new_bundle.vmk,
            &[
                ("vault_kdf_salt", &new_bundle.vault_kdf_salt),
                ("vault_key_check", &new_bundle.vault_key_check),
                (
                    "vault_wrapped_vmk_recovery",
                    &new_bundle.wrapped_vmk_by_recovery,
                ),
            ],
            "owner",
            50,
        )
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    assert_eq!(
        storage.get_sync_state("vault_kdf_salt").unwrap().as_deref(),
        Some(new_bundle.vault_kdf_salt.as_str())
    );
    let rotated_deleted = storage.get_item(deleted_id).unwrap().unwrap();
    assert!(rotated_deleted.deleted_at.is_some());
    assert_eq!(
        storage
            .decrypt_e2ee_inline_item(&new_bundle.vmk, &rotated_deleted, None)
            .unwrap()
            .title,
        "Deleted Secret"
    );
    let restored = storage
        .restore_item_revision(deleted_id, 1, "owner", 60)
        .unwrap();
    assert!(restored.item.deleted_at.is_none());
    assert_eq!(
        storage
            .decrypt_e2ee_inline_item(&new_bundle.vmk, &restored.item, None)
            .unwrap()
            .title,
        "Deleted Secret"
    );
}

#[test]
fn verify_vault_rekeyable_and_rotate_reject_unwrappable_items() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("rotate-unwrappable.db");
    let storage = Storage::open(&db_path).unwrap();

    let bundle_a = setup_vault_credentials("pass-a-123", KdfParams::interactive()).unwrap();
    let bundle_b = setup_vault_credentials("pass-b-456", KdfParams::interactive()).unwrap();
    let bundle_c = setup_vault_credentials("pass-c-789", KdfParams::interactive()).unwrap();

    storage
        .set_sync_state("vault_kdf_salt", &bundle_a.vault_kdf_salt, 10)
        .unwrap();
    storage
        .set_sync_state("vault_key_check", &bundle_a.vault_key_check, 10)
        .unwrap();

    let item_id = "01JFOREIGNITEM00000000001";
    let enc_b =
        encrypt_inline_item(&bundle_b.vmk, "vk_1", item_id, "Foreign", Some("Body")).unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some(item_id.to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc_b.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_b.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            20,
        )
        .unwrap();

    let verify_err = storage.verify_vault_rekeyable(&bundle_a.vmk).unwrap_err();
    assert!(matches!(verify_err, StorageError::Conflict(_)));

    let rotate_err = storage
        .rotate_vault_key_and_credentials(
            &bundle_a.vmk,
            &bundle_c.vmk,
            &[
                ("vault_kdf_salt", &bundle_c.vault_kdf_salt),
                ("vault_key_check", &bundle_c.vault_key_check),
            ],
            "owner",
            30,
        )
        .unwrap_err();
    assert!(matches!(rotate_err, StorageError::Conflict(_)));
    assert_eq!(
        storage.get_sync_state("vault_kdf_salt").unwrap().as_deref(),
        Some(bundle_a.vault_kdf_salt.as_str())
    );
}

#[test]
fn query_graph_filters_folders_soft_deletes_and_isolates_vault_items() {
    let storage = Storage::open_in_memory().unwrap();
    let salt = generate_vault_salt_with_params(KdfParams::new(1024, 1, 1).unwrap()).unwrap();
    let vmk = derive_vault_master_key("graph-vault-pass", &salt).unwrap();

    let work = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-work".to_owned()),
                parent_id: None,
                name: "Work".to_owned(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let personal = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-personal".to_owned()),
                parent_id: None,
                name: "Personal".to_owned(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let vault_root = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-vault-root".to_owned()),
                parent_id: None,
                name: "Vault".to_owned(),
                icon: None,
                sort_order: Some(2),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let vault_child = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-vault-child".to_owned()),
                parent_id: Some(Some(vault_root.id.clone())),
                name: "Vault Sub".to_owned(),
                icon: None,
                sort_order: Some(3),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();

    assert!(!storage.is_vault_folder(None).unwrap());
    assert!(!storage.is_vault_folder(Some(&work.id)).unwrap());
    assert!(storage.is_vault_folder(Some(&vault_root.id)).unwrap());
    assert!(storage.is_vault_folder(Some(&vault_child.id)).unwrap());

    for (id, folder_id, title, updated_at) in [
        ("node-a", Some(work.id.as_str()), "Alpha", 200),
        ("node-b", Some(work.id.as_str()), "Beta", 210),
        ("node-c", Some(personal.id.as_str()), "Gamma", 220),
        ("node-deleted", Some(work.id.as_str()), "Deleted", 230),
        (
            "node-vault-child",
            Some(vault_child.id.as_str()),
            "VaultChildPlain",
            240,
        ),
    ] {
        storage
            .create_item(
                ItemCreate {
                    id: Some(id.to_owned()),
                    folder_id: folder_id.map(str::to_owned),
                    kind: ItemKind::Markdown,
                    mime_type: None,
                    title: Some(title.to_owned()),
                    content_inline: Some("body".to_owned()),
                    blob_sha256: None,
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: Some(id == "node-a"),
                    tags: None,
                    tag_ids: None,
                },
                "owner",
                updated_at,
            )
            .unwrap();
    }
    storage
        .delete_item("node-deleted", false, "owner", 250)
        .unwrap();

    let enc_vault = encrypt_inline_item(
        &vmk,
        "vk_1",
        "node-vault-e2ee",
        "Vault Secret",
        Some("Secret body"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("node-vault-e2ee".to_owned()),
                folder_id: Some(vault_root.id.clone()),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc_vault.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_vault.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            260,
        )
        .unwrap();

    storage
        .upsert_item_link(&ItemLink {
            source_item_id: "node-a".to_owned(),
            target_item_id: "node-b".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: Some("See [[node-b]]".to_owned()),
        })
        .unwrap();
    storage
        .upsert_item_link(&ItemLink {
            source_item_id: "node-a".to_owned(),
            target_item_id: "node-c".to_owned(),
            link_type: LinkType::Embed,
            context_snippet: Some("![[node-c]]".to_owned()),
        })
        .unwrap();
    storage
        .upsert_item_link(&ItemLink {
            source_item_id: "node-a".to_owned(),
            target_item_id: "node-deleted".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: None,
        })
        .unwrap();
    storage
        .upsert_item_link(&ItemLink {
            source_item_id: "node-b".to_owned(),
            target_item_id: "node-vault-e2ee".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: None,
        })
        .unwrap();
    storage
        .upsert_item_link(&ItemLink {
            source_item_id: "node-b".to_owned(),
            target_item_id: "node-vault-child".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: None,
        })
        .unwrap();

    let public_all: GraphSnapshot = storage.query_graph(None, false).unwrap();
    let public_ids: HashSet<&str> = public_all.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(public_ids, HashSet::from(["node-a", "node-b", "node-c"]));
    assert!(public_all.nodes.iter().all(|n| !n.from_vault));
    assert_eq!(public_all.edges.len(), 2);
    assert!(
        public_all
            .edges
            .iter()
            .all(|e| public_ids.contains(e.source.as_str())
                && public_ids.contains(e.target.as_str()))
    );

    let work_only = storage.query_graph(Some(&work.id), false).unwrap();
    let work_ids: HashSet<&str> = work_only.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(work_ids, HashSet::from(["node-a", "node-b"]));
    assert_eq!(work_only.edges.len(), 1);
    assert_eq!(work_only.edges[0].source, "node-a");
    assert_eq!(work_only.edges[0].target, "node-b");
    assert_eq!(work_only.edges[0].link_type, LinkType::Reference);

    let vault_child_excluded = storage.query_graph(Some(&vault_child.id), false).unwrap();
    assert!(vault_child_excluded.nodes.is_empty());
    assert!(vault_child_excluded.edges.is_empty());

    let with_vault = storage.query_graph(None, true).unwrap();
    let all_ids: HashSet<&str> = with_vault.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        all_ids,
        HashSet::from([
            "node-a",
            "node-b",
            "node-c",
            "node-vault-child",
            "node-vault-e2ee"
        ])
    );
    assert!(
        with_vault
            .nodes
            .iter()
            .find(|n| n.id == "node-vault-e2ee")
            .unwrap()
            .from_vault
    );
    assert!(
        with_vault
            .nodes
            .iter()
            .find(|n| n.id == "node-vault-child")
            .unwrap()
            .from_vault
    );
}

#[test]
fn has_any_vault_scope_tracks_vault_folders_and_encrypted_items() {
    let storage = Storage::open_in_memory().unwrap();
    assert!(!storage.has_any_vault_scope().unwrap());

    let public_folder = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-public".to_owned()),
                parent_id: None,
                name: "Public".to_owned(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-public".to_owned()),
                folder_id: Some(public_folder.id),
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Public Note".to_owned()),
                content_inline: Some("Plain body".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();
    assert!(!storage.has_any_vault_scope().unwrap());

    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-vault".to_owned()),
                parent_id: None,
                name: "Vault".to_owned(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            1_000,
        )
        .unwrap();
    assert!(storage.has_any_vault_scope().unwrap());

    let enc_only_storage = Storage::open_in_memory().unwrap();
    assert!(!enc_only_storage.has_any_vault_scope().unwrap());
    enc_only_storage
        .create_item(
            ItemCreate {
                id: Some("item-e2ee".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: Some("cipher".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(json!({ "nonce": "n", "wrapped_dek": "d", "key_id": "k" })),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();
    assert!(enc_only_storage.has_any_vault_scope().unwrap());
}

#[test]
fn config_sync_delete_epochs_and_atomic_sync_delta() {
    let storage = Storage::open_in_memory().unwrap();
    assert!(storage.get_config_delete_epochs().unwrap().is_empty());

    storage
        .upsert_config_from_sync(&ConfigEntry {
            key: "theme.active".to_owned(),
            value: json!("dark"),
            revision: 5,
            updated_at: 100,
        })
        .unwrap();
    storage
        .upsert_config_from_sync(&ConfigEntry {
            key: "keymap.mode".to_owned(),
            value: json!("vim"),
            revision: 3,
            updated_at: 100,
        })
        .unwrap();

    let deleted = storage
        .apply_config_sync_delta(
            &[ConfigEntry {
                key: "theme.active".to_owned(),
                value: json!("monokai"),
                revision: 1,
                updated_at: 200,
            }],
            &["keymap.mode", "missing.key"],
            &["theme.active", "keymap.mode", "theme.active"],
            200,
        )
        .unwrap();
    assert_eq!(deleted, 1);

    let theme = storage.get_config("theme.active").unwrap().unwrap();
    assert_eq!(theme.revision, 1);
    assert_eq!(theme.value, json!("monokai"));
    assert!(storage.get_config("keymap.mode").unwrap().is_none());

    let epochs = storage.get_config_delete_epochs().unwrap();
    assert_eq!(epochs.get("theme.active").copied(), Some(1));
    assert_eq!(epochs.get("keymap.mode").copied(), Some(1));

    storage
        .record_config_sync_deletions(&["theme.active", "  "], 300)
        .unwrap();
    let epochs2 = storage.get_config_delete_epochs().unwrap();
    assert_eq!(epochs2.get("theme.active").copied(), Some(2));
    assert_eq!(epochs2.get("keymap.mode").copied(), Some(1));
}

#[test]
fn list_configs_with_delete_epochs_reads_atomic_snapshot() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("snapshot.db");
    let writer_storage = Storage::open(&db_path).unwrap();
    let reader_storage = Storage::open(&db_path).unwrap();

    writer_storage
        .upsert_config_from_sync(&ConfigEntry {
            key: "theme.active".to_owned(),
            value: json!("initial"),
            revision: 5,
            updated_at: 100,
        })
        .unwrap();
    writer_storage
        .upsert_config_from_sync(&ConfigEntry {
            key: "keymap.mode".to_owned(),
            value: json!("vim"),
            revision: 3,
            updated_at: 100,
        })
        .unwrap();

    let (prefixed, initial_epochs) = reader_storage
        .list_configs_with_delete_epochs(Some("theme."))
        .unwrap();
    assert_eq!(prefixed.len(), 1);
    assert_eq!(prefixed[0].key, "theme.active");
    assert_eq!(prefixed[0].revision, 5);
    assert!(initial_epochs.is_empty());

    let writer_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer_done_flag = std::sync::Arc::clone(&writer_done);

    let writer = std::thread::spawn(move || {
        for epoch in 1u64..=200 {
            writer_storage
                .apply_config_sync_delta(
                    &[ConfigEntry {
                        key: "theme.active".to_owned(),
                        value: json!(epoch),
                        revision: 1,
                        updated_at: 200 + epoch as i64,
                    }],
                    &[],
                    &["theme.active"],
                    200 + epoch as i64,
                )
                .unwrap();
        }
        writer_done_flag.store(true, std::sync::atomic::Ordering::Release);
    });

    let mut reads = 0usize;
    while !writer_done.load(std::sync::atomic::Ordering::Acquire) || reads == 0 {
        let (entries, epochs) = reader_storage
            .list_configs_with_delete_epochs(None)
            .unwrap();
        let epoch = epochs.get("theme.active").copied().unwrap_or(0);
        let theme = entries
            .iter()
            .find(|e| e.key == "theme.active")
            .expect("theme.active must be present in every snapshot");
        if epoch == 0 {
            assert_eq!(theme.revision, 5);
            assert_eq!(theme.value, json!("initial"));
        } else {
            assert_eq!(theme.revision, 1);
            assert_eq!(theme.value, json!(epoch));
        }
        reads += 1;
    }

    writer.join().unwrap();
    let (final_entries, final_epochs) = reader_storage
        .list_configs_with_delete_epochs(None)
        .unwrap();
    assert_eq!(final_epochs.get("theme.active").copied(), Some(200));
    let final_theme = final_entries
        .iter()
        .find(|e| e.key == "theme.active")
        .unwrap();
    assert_eq!(final_theme.revision, 1);
    assert_eq!(final_theme.value, json!(200));
}

#[test]
fn vault_transition_rejects_in_flight_scrubs_failed_acked_and_handles_oversized_and_direct_patch() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("vault-scrub.db");
    let storage = Storage::open(&db_path).unwrap();
    let bundle = setup_vault_credentials("storage-vault-pass", KdfParams::interactive()).unwrap();
    let vault = storage
        .create_folder(
            FolderCreate {
                id: Some("vf-1".to_owned()),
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

    let created = storage
        .create_item(
            ItemCreate {
                id: Some("in-flight-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("InFlightTitleSecret".to_owned()),
                content_inline: Some("InFlightBodySecret".to_owned()),
                blob_sha256: None,
                metadata: Some(json!({ "note": "meta-secret" })),
                extracted_text: Some("OcrSecretText".to_owned()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .unwrap();
    let inflight = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-inflight-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(created.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": created.item.id,
                    "title": "InFlightTitleSecret",
                    "content_inline": "InFlightBodySecret",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            110,
        )
        .unwrap();
    storage.mark_outbox_in_flight(&[inflight.id], 115).unwrap();

    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &created.item.id,
        "InFlightTitleSecret",
        Some("InFlightBodySecret"),
    )
    .unwrap();
    let err = storage.patch_item_for_vault_transition(
        &created.item.id,
        ItemPatch {
            base_revision: 1,
            folder_id: Some(Some(vault.id.clone())),
            kind: None,
            mime_type: None,
            title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
            content_inline: Some(enc.content_inline.clone()),
            blob_sha256: None,
            metadata: None,
            extracted_text: Some(None),
            encryption_mode: Some(EncryptionMode::E2eeV1),
            encryption_meta: Some(Some(serde_json::to_value(&enc.encryption_meta).unwrap())),
            ai_index_status: Some(AiIndexStatus::Disabled),
            pinned: None,
            tags: None,
            tag_ids: None,
        },
        "owner",
        120,
        VaultTransitionOptions {
            vmk: &bundle.vmk,
            key_id: "vk_1",
            client_mutation_id: "m-vault-move-1",
            fallback_base_revision: None,
        },
    );
    assert!(matches!(err, Err(StorageError::Conflict(_))));
    assert_eq!(
        storage
            .get_item(&created.item.id)
            .unwrap()
            .unwrap()
            .encryption_mode,
        EncryptionMode::None
    );

    storage
        .mark_outbox_failed("m-inflight-1", "boom", 125)
        .unwrap();
    let acked = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-acked-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(created.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": created.item.id,
                    "title": "AckedSecret",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            130,
        )
        .unwrap();
    storage
        .mark_outbox_acked(&acked.client_mutation_id, 131)
        .unwrap();

    let moved = storage
        .patch_item_for_vault_transition(
            &created.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: Some(Some(vault.id.clone())),
                kind: None,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: Some(enc.content_inline),
                blob_sha256: None,
                metadata: None,
                extracted_text: Some(None),
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(serde_json::to_value(&enc.encryption_meta).unwrap())),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            140,
            VaultTransitionOptions {
                vmk: &bundle.vmk,
                key_id: "vk_1",
                client_mutation_id: "m-vault-move-2",
                fallback_base_revision: None,
            },
        )
        .unwrap();
    assert_eq!(moved.item.revision, 2);
    assert_eq!(moved.item.extracted_text, None);
    assert!(storage.get_outbox_entry("m-inflight-1").unwrap().is_none());
    assert!(storage.get_outbox_entry("m-acked-1").unwrap().is_none());
    assert!(
        storage
            .get_outbox_entry("m-vault-move-2")
            .unwrap()
            .is_some()
    );
    let rev1 = storage
        .get_item_revision(&created.item.id, 1)
        .unwrap()
        .unwrap();
    assert_eq!(rev1.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(rev1.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert_eq!(rev1.metadata, json!({}));
    storage.verify_vault_rekeyable(&bundle.vmk).unwrap();

    let large_body = "x".repeat(220 * 1024);
    let large = storage
        .create_item(
            ItemCreate {
                id: Some("large-rev-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Plaintext,
                mime_type: None,
                title: Some("LargeSecretTitle".to_owned()),
                content_inline: Some(large_body),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            200,
        )
        .unwrap();
    let large_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &large.item.id,
        "LargeSecretTitle",
        Some("compact-v2"),
    )
    .unwrap();
    storage
        .patch_item_for_vault_transition(
            &large.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: Some(Some(vault.id.clone())),
                kind: None,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: Some(large_enc.content_inline),
                blob_sha256: None,
                metadata: None,
                extracted_text: Some(None),
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(
                    serde_json::to_value(&large_enc.encryption_meta).unwrap(),
                )),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            210,
            VaultTransitionOptions {
                vmk: &bundle.vmk,
                key_id: "vk_1",
                client_mutation_id: "m-large-move",
                fallback_base_revision: None,
            },
        )
        .unwrap();
    let large_rev1 = storage
        .get_item_revision(&large.item.id, 1)
        .unwrap()
        .unwrap();
    assert_eq!(large_rev1.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(large_rev1.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(large_rev1.content_inline.is_none());
    assert!(large_rev1.encryption_meta.is_some());
    storage.verify_vault_rekeyable(&bundle.vmk).unwrap();

    let peer = storage
        .create_item(
            ItemCreate {
                id: Some("direct-peer".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Peer".to_owned()),
                content_inline: Some("Body".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            300,
        )
        .unwrap();
    let direct = storage
        .create_item(
            ItemCreate {
                id: Some("direct-patch-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("DirectSecretTitle".to_owned()),
                content_inline: Some("DirectSecretBody".to_owned()),
                blob_sha256: None,
                metadata: Some(json!({ "url": "https://secret.example" })),
                extracted_text: Some("DirectOcrSecret".to_owned()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            300,
        )
        .unwrap();
    storage
        .upsert_item_link(&ItemLink {
            source_item_id: direct.item.id.clone(),
            target_item_id: peer.item.id.clone(),
            link_type: LinkType::Reference,
            context_snippet: Some("DirectSecretSnippet".to_owned()),
        })
        .unwrap();
    let direct_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &direct.item.id,
        "DirectSecretTitle",
        Some("DirectSecretBody"),
    )
    .unwrap();
    let direct_patched = storage
        .patch_item(
            &direct.item.id,
            ItemPatch {
                base_revision: 1,
                folder_id: Some(Some(vault.id)),
                kind: None,
                mime_type: None,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: Some(direct_enc.content_inline),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(
                    serde_json::to_value(&direct_enc.encryption_meta).unwrap(),
                )),
                ai_index_status: Some(AiIndexStatus::Pending),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            "owner",
            310,
        )
        .unwrap();
    assert_eq!(direct_patched.item.extracted_text, None);
    assert_eq!(direct_patched.item.ai_index_status, AiIndexStatus::Disabled);
    let direct_rev1 = storage
        .get_item_revision(&direct.item.id, 1)
        .unwrap()
        .unwrap();
    assert_eq!(direct_rev1.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(direct_rev1.content_inline.is_none());
    assert_eq!(direct_rev1.metadata, json!({}));
    assert!(
        storage
            .get_outgoing_links(&direct.item.id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(storage.raw_fts_count_for_item(&direct.item.id).unwrap(), 0);
}

#[test]
fn vault_transition_rejects_attempted_or_interrupted_pending_mutations_until_reconciled() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("vault-attempted.db");
    let storage = Storage::open(&db_path).unwrap();
    let bundle = setup_vault_credentials("attempted-pass", KdfParams::interactive()).unwrap();
    let vault = storage
        .create_folder(
            FolderCreate {
                id: Some("vault-attempted".to_owned()),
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

    let created = storage
        .create_item(
            ItemCreate {
                id: Some("attempted-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("AttemptedTitle".to_owned()),
                content_inline: Some("AttemptedBody".to_owned()),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .unwrap();
    let entry = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-attempted-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(created.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": created.item.id,
                    "title": "AttemptedTitle",
                    "content_inline": "AttemptedBody",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            110,
        )
        .unwrap();

    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &created.item.id,
        "AttemptedTitle",
        Some("AttemptedBody"),
    )
    .unwrap();
    let make_patch = || ItemPatch {
        base_revision: 1,
        folder_id: Some(Some(vault.id.clone())),
        kind: None,
        mime_type: None,
        title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
        content_inline: Some(enc.content_inline.clone()),
        blob_sha256: None,
        metadata: None,
        extracted_text: Some(None),
        encryption_mode: Some(EncryptionMode::E2eeV1),
        encryption_meta: Some(Some(serde_json::to_value(&enc.encryption_meta).unwrap())),
        ai_index_status: Some(AiIndexStatus::Disabled),
        pinned: None,
        tags: None,
        tag_ids: None,
    };

    let claimed = storage.claim_due_outbox(10, 115).unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, entry.id);
    assert_eq!(claimed[0].status, OutboxStatus::InFlight);
    assert!(storage.claim_due_outbox(10, 116).unwrap().is_empty());

    assert_eq!(
        storage
            .requeue_in_flight_with_error(Some(&[entry.id]), "interrupted while in flight", 118)
            .unwrap(),
        1
    );
    let interrupted = storage.patch_item_for_vault_transition(
        &created.item.id,
        make_patch(),
        "owner",
        120,
        VaultTransitionOptions {
            vmk: &bundle.vmk,
            key_id: "vk_1",
            client_mutation_id: "m-vault-move-interrupted",
            fallback_base_revision: None,
        },
    );
    assert!(matches!(interrupted, Err(StorageError::Conflict(_))));
    assert!(storage.get_outbox_entry("m-attempted-1").unwrap().is_some());

    let retried = storage
        .mark_outbox_retry("m-attempted-1", "lost response", 125, 0)
        .unwrap();
    assert_eq!(retried.status, OutboxStatus::Pending);
    assert_eq!(retried.attempt_count, 1);

    let rejected = storage.patch_item_for_vault_transition(
        &created.item.id,
        make_patch(),
        "owner",
        130,
        VaultTransitionOptions {
            vmk: &bundle.vmk,
            key_id: "vk_1",
            client_mutation_id: "m-vault-move-attempted",
            fallback_base_revision: None,
        },
    );
    assert!(matches!(rejected, Err(StorageError::Conflict(_))));
    assert_eq!(
        storage
            .get_item(&created.item.id)
            .unwrap()
            .unwrap()
            .encryption_mode,
        EncryptionMode::None
    );

    assert!(storage.mark_outbox_acked("m-attempted-1", 135).unwrap());
    let moved = storage
        .patch_item_for_vault_transition(
            &created.item.id,
            make_patch(),
            "owner",
            140,
            VaultTransitionOptions {
                vmk: &bundle.vmk,
                key_id: "vk_1",
                client_mutation_id: "m-vault-move-ok",
                fallback_base_revision: None,
            },
        )
        .unwrap();
    assert_eq!(moved.item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(moved.item.revision, 2);
    assert!(storage.get_outbox_entry("m-attempted-1").unwrap().is_none());
    let replacement = storage
        .get_outbox_entry("m-vault-move-ok")
        .unwrap()
        .unwrap();
    assert_eq!(replacement.base_revision, Some(1));
}

#[test]
fn claim_due_outbox_preserves_head_of_line_order_and_requeues_ids_cleanly() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("claim-order.db");
    let storage = Storage::open(&db_path).unwrap();

    let first = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-claim-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("claim-item".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "title": "First" })),
                payload: None,
            },
            100,
        )
        .unwrap();
    let second = storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-claim-2".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("claim-item".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "title": "Second" })),
                payload: None,
            },
            100,
        )
        .unwrap();
    storage
        .mark_outbox_retry("m-claim-1", "backoff", 100, 500)
        .unwrap();

    assert!(storage.claim_due_outbox(10, 599).unwrap().is_empty());
    let claimed = storage.claim_due_outbox(10, 600).unwrap();
    assert_eq!(
        claimed.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![first.id, second.id]
    );
    assert_eq!(storage.requeue_in_flight_ids(&[second.id], 610).unwrap(), 1);
    let second_after = storage.get_outbox_entry("m-claim-2").unwrap().unwrap();
    assert_eq!(second_after.status, OutboxStatus::Pending);
    assert_eq!(second_after.attempt_count, 0);
    assert!(second_after.last_error.is_none());
    let first_after = storage.get_outbox_entry("m-claim-1").unwrap().unwrap();
    assert_eq!(first_after.status, OutboxStatus::InFlight);
}

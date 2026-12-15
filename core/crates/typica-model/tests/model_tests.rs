use serde_json::json;
use std::str::FromStr;
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ConfigEntry, ENCRYPTED_TITLE_PLACEHOLDER,
    EncryptionMode, Folder, FolderCreate, FolderPatch, Item, ItemCreate, ItemDetail, ItemKind,
    ItemLink, ItemLinkNeighbor, ItemPatch, ItemRevision, LinkType, LinkedItemSummary,
    MAX_INLINE_CONTENT_BYTES, ModelError, PublicShare, PushMutation, SyncDeltaEntities,
    SyncDeltaResponse, SyncEntityType, SyncLogEntry, SyncOp, SyncPushRequest, SyncPushResponse,
    Tag, TagSummary, VaultParams,
};

#[test]
fn item_kind_round_trip_and_default_mime_types() {
    let cases = [
        (ItemKind::Markdown, "markdown", "text/markdown"),
        (ItemKind::Plaintext, "plaintext", "text/plain"),
        (ItemKind::Link, "link", "application/vnd.typica.link+json"),
        (ItemKind::Html, "html", "text/html"),
        (ItemKind::Json, "json", "application/json"),
        (ItemKind::Jsonl, "jsonl", "application/x-ndjson"),
        (ItemKind::Xml, "xml", "application/xml"),
        (ItemKind::Image, "image", "image/png"),
        (ItemKind::Audio, "audio", "audio/mpeg"),
        (ItemKind::Video, "video", "video/mp4"),
        (ItemKind::File, "file", "application/octet-stream"),
    ];

    for (kind, wire, expected_mime) in cases {
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, format!("\"{wire}\""));
        let decoded: ItemKind = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, kind);
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.to_string(), wire);
        assert_eq!(ItemKind::from_str(wire).unwrap(), kind);
        assert_eq!(kind.default_mime_type(), expected_mime);
    }

    assert!(matches!(
        ItemKind::from_str("unknown"),
        Err(ModelError::InvalidItemKind(_))
    ));
}

#[test]
fn enum_wire_representations_round_trip() {
    assert_eq!(
        serde_json::to_string(&EncryptionMode::None).unwrap(),
        "\"none\""
    );
    assert_eq!(
        serde_json::to_string(&EncryptionMode::E2eeV1).unwrap(),
        "\"e2ee_v1\""
    );
    assert_eq!(
        serde_json::from_str::<EncryptionMode>("\"e2ee_v1\"").unwrap(),
        EncryptionMode::E2eeV1
    );
    assert!(!EncryptionMode::None.is_encrypted());
    assert!(EncryptionMode::E2eeV1.is_encrypted());
    assert_eq!(
        EncryptionMode::from_str("e2ee_v1").unwrap(),
        EncryptionMode::E2eeV1
    );
    assert!(EncryptionMode::from_str("aes").is_err());

    for (status, wire) in [
        (AiIndexStatus::Disabled, "disabled"),
        (AiIndexStatus::Pending, "pending"),
        (AiIndexStatus::Indexed, "indexed"),
        (AiIndexStatus::Failed, "failed"),
    ] {
        assert_eq!(status.as_str(), wire);
        assert_eq!(
            serde_json::from_str::<AiIndexStatus>(&format!("\"{wire}\"")).unwrap(),
            status
        );
        assert_eq!(AiIndexStatus::from_str(wire).unwrap(), status);
    }
    assert!(AiIndexStatus::from_str("queued").is_err());

    for (policy, wire) in [
        (AiIndexPolicy::Inherit, "inherit"),
        (AiIndexPolicy::Enabled, "enabled"),
        (AiIndexPolicy::Disabled, "disabled"),
    ] {
        assert_eq!(policy.as_str(), wire);
        assert_eq!(
            serde_json::from_str::<AiIndexPolicy>(&format!("\"{wire}\"")).unwrap(),
            policy
        );
        assert_eq!(AiIndexPolicy::from_str(wire).unwrap(), policy);
    }
    assert!(AiIndexPolicy::from_str("auto").is_err());

    for (link_type, wire) in [
        (LinkType::Reference, "reference"),
        (LinkType::Embed, "embed"),
    ] {
        assert_eq!(link_type.as_str(), wire);
        assert_eq!(
            serde_json::from_str::<LinkType>(&format!("\"{wire}\"")).unwrap(),
            link_type
        );
        assert_eq!(LinkType::from_str(wire).unwrap(), link_type);
    }
    assert!(LinkType::from_str("alias").is_err());

    for (entity, wire) in [
        (SyncEntityType::Item, "item"),
        (SyncEntityType::Folder, "folder"),
        (SyncEntityType::Tag, "tag"),
        (SyncEntityType::Config, "config"),
    ] {
        assert_eq!(entity.as_str(), wire);
        assert_eq!(
            serde_json::from_str::<SyncEntityType>(&format!("\"{wire}\"")).unwrap(),
            entity
        );
        assert_eq!(SyncEntityType::from_str(wire).unwrap(), entity);
    }
    assert!(SyncEntityType::from_str("blob").is_err());

    for (op, wire) in [(SyncOp::Upsert, "upsert"), (SyncOp::Delete, "delete")] {
        assert_eq!(op.as_str(), wire);
        assert_eq!(
            serde_json::from_str::<SyncOp>(&format!("\"{wire}\"")).unwrap(),
            op
        );
        assert_eq!(SyncOp::from_str(wire).unwrap(), op);
    }
    assert!(SyncOp::from_str("patch").is_err());
}

#[test]
fn item_and_item_detail_json_round_trip() {
    let raw = json!({
        "id": "01JABCDEF0123456789ABCDEFG",
        "folder_id": "01JFOLDER0123456789ABCDEF",
        "kind": "markdown",
        "mime_type": "text/markdown",
        "title": "Architecture Notes",
        "content_inline": "# Hello\n\n[[01JTARGET0123456789ABCDEFG]]",
        "blob_sha256": null,
        "blob_url": null,
        "byte_size": 43,
        "metadata": { "lang": "zh-CN", "word_count": 5 },
        "extracted_text": null,
        "encryption_mode": "none",
        "encryption_meta": null,
        "ai_index_status": "pending",
        "revision": 3,
        "pinned": true,
        "created_at": 1730000000000_i64,
        "updated_at": 1730000100000_i64,
        "deleted_at": null,
        "tags": [
            { "id": "01JTAG01", "name": "research/llm", "color": "#336699" }
        ],
        "backlinks": [],
        "outgoing_links": [
            {
                "source_item_id": "01JABCDEF0123456789ABCDEFG",
                "target_item_id": "01JTARGET0123456789ABCDEFG",
                "link_type": "reference",
                "context_snippet": "[[01JTARGET0123456789ABCDEFG]]",
                "item": {
                    "id": "01JTARGET0123456789ABCDEFG",
                    "title": "Target",
                    "kind": "plaintext",
                    "folder_id": null,
                    "updated_at": 1730000050000_i64
                }
            }
        ]
    });

    let detail: ItemDetail = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(detail.item.id, "01JABCDEF0123456789ABCDEFG");
    assert_eq!(detail.item.kind, ItemKind::Markdown);
    assert!(detail.item.pinned);
    assert!(!detail.item.is_encrypted());
    assert!(!detail.item.is_deleted());
    assert!(detail.item.validate_inline_size().is_ok());
    assert_eq!(detail.tags.len(), 1);
    assert_eq!(detail.outgoing_links.len(), 1);

    let reserialized = serde_json::to_value(&detail).unwrap();
    assert_eq!(reserialized, raw);

    let mut int_pinned_raw = raw.clone();
    int_pinned_raw["pinned"] = json!(1);
    let item_from_int: Item = serde_json::from_value(int_pinned_raw).unwrap();
    assert!(item_from_int.pinned);

    let mut bad_pinned_raw = raw;
    bad_pinned_raw["pinned"] = json!(2);
    assert!(serde_json::from_value::<Item>(bad_pinned_raw).is_err());
}

#[test]
fn item_inline_size_limit_and_encrypted_placeholder() {
    assert_eq!(ENCRYPTED_TITLE_PLACEHOLDER, "[Encrypted]");
    let exact_limit = "a".repeat(MAX_INLINE_CONTENT_BYTES);
    let over_limit = "a".repeat(MAX_INLINE_CONTENT_BYTES + 1);

    let mut item = Item {
        id: "item_1".to_string(),
        folder_id: None,
        kind: ItemKind::Plaintext,
        mime_type: ItemKind::Plaintext.default_mime_type().to_string(),
        title: ENCRYPTED_TITLE_PLACEHOLDER.to_string(),
        content_inline: Some(exact_limit),
        blob_sha256: None,
        blob_url: None,
        byte_size: MAX_INLINE_CONTENT_BYTES as u64,
        metadata: json!({}),
        extracted_text: None,
        encryption_mode: EncryptionMode::E2eeV1,
        encryption_meta: Some(json!({"version": "e2ee_v1"})),
        ai_index_status: AiIndexStatus::Disabled,
        revision: 1,
        pinned: false,
        created_at: 1,
        updated_at: 1,
        deleted_at: None,
    };

    assert!(item.is_encrypted());
    assert!(item.validate_inline_size().is_ok());

    item.content_inline = Some(over_limit);
    assert_eq!(
        item.validate_inline_size(),
        Err(ModelError::InlineContentTooLarge {
            max_bytes: MAX_INLINE_CONTENT_BYTES,
            actual_bytes: MAX_INLINE_CONTENT_BYTES + 1,
        })
    );
}

#[test]
fn item_create_and_patch_distinguish_omitted_vs_null() {
    let create = ItemCreate {
        id: None,
        folder_id: Some("folder_1".to_string()),
        kind: ItemKind::Jsonl,
        mime_type: None,
        title: Some("Dataset".to_string()),
        content_inline: Some("{\"a\":1}\n".to_string()),
        blob_sha256: None,
        metadata: Some(json!({"line_count": 1})),
        extracted_text: None,
        encryption_mode: EncryptionMode::None,
        encryption_meta: None,
        ai_index_status: None,
        pinned: Some(true),
        tags: Some(vec!["data".to_string()]),
        tag_ids: None,
    };
    let create_json = serde_json::to_string(&create).unwrap();
    let create_roundtrip: ItemCreate = serde_json::from_str(&create_json).unwrap();
    assert_eq!(create_roundtrip, create);

    let patch_omit: ItemPatch = serde_json::from_str(r#"{"base_revision":2}"#).unwrap();
    assert_eq!(patch_omit.base_revision, 2);
    assert_eq!(patch_omit.folder_id, None);
    assert_eq!(patch_omit.content_inline, None);
    let patch_omit_val = serde_json::to_value(&patch_omit).unwrap();
    assert_eq!(patch_omit_val, json!({"base_revision": 2}));

    let patch_clear: ItemPatch =
        serde_json::from_str(r#"{"base_revision":2,"folder_id":null,"title":"Renamed"}"#).unwrap();
    assert_eq!(patch_clear.folder_id, Some(None));
    assert_eq!(patch_clear.title.as_deref(), Some("Renamed"));
    let patch_clear_val = serde_json::to_value(&patch_clear).unwrap();
    assert_eq!(
        patch_clear_val,
        json!({"base_revision": 2, "folder_id": null, "title": "Renamed"})
    );
}

#[test]
fn folder_tag_link_revision_blob_config_round_trip() {
    let folder: Folder = serde_json::from_value(json!({
        "id": "fld_1",
        "parent_id": null,
        "name": "Vault",
        "icon": "lock",
        "sort_order": -5,
        "is_vault": 1,
        "ai_index_policy": "disabled",
        "created_at": 1000,
        "updated_at": 2000,
        "deleted_at": null
    }))
    .unwrap();
    assert!(folder.is_vault);
    assert_eq!(folder.sort_order, -5);
    assert_eq!(folder.ai_index_policy, AiIndexPolicy::Disabled);

    let folder_create = FolderCreate {
        id: None,
        parent_id: Some(None),
        name: "Root".to_string(),
        icon: None,
        sort_order: Some(0),
        is_vault: Some(false),
        ai_index_policy: Some(AiIndexPolicy::Inherit),
    };
    let folder_create_val = serde_json::to_value(&folder_create).unwrap();
    assert_eq!(folder_create_val["parent_id"], json!(null));

    let folder_patch: FolderPatch =
        serde_json::from_str(r#"{"parent_id":"fld_parent","is_vault":1}"#).unwrap();
    assert_eq!(folder_patch.parent_id, Some(Some("fld_parent".to_string())));
    assert_eq!(folder_patch.is_vault, Some(true));

    let tag = Tag {
        id: "tag_1".to_string(),
        name: "research/ml".to_string(),
        color: Some("#00aa88".to_string()),
        created_at: 1000,
        deleted_at: None,
    };
    assert_eq!(
        serde_json::from_str::<Tag>(&serde_json::to_string(&tag).unwrap()).unwrap(),
        tag
    );

    let link = ItemLink {
        source_item_id: "item_a".to_string(),
        target_item_id: "item_b".to_string(),
        link_type: LinkType::Embed,
        context_snippet: Some("![[item_b]]".to_string()),
    };
    assert_eq!(
        serde_json::from_str::<ItemLink>(&serde_json::to_string(&link).unwrap()).unwrap(),
        link
    );

    let rev = ItemRevision {
        id: "rev_1".to_string(),
        item_id: "item_a".to_string(),
        revision: 1,
        kind: None,
        mime_type: None,
        title: "Initial".to_string(),
        content_inline: Some("body".to_string()),
        blob_sha256: None,
        metadata: json!({}),
        encryption_mode: EncryptionMode::None,
        encryption_meta: None,
        actor: "mcp:claude".to_string(),
        created_at: 1000,
    };
    assert_eq!(
        serde_json::from_str::<ItemRevision>(&serde_json::to_string(&rev).unwrap()).unwrap(),
        rev
    );

    let valid_sha = "a".repeat(64);
    assert!(BlobMeta::is_valid_sha256(&valid_sha));
    assert!(!BlobMeta::is_valid_sha256(&"A".repeat(64)));
    assert!(!BlobMeta::is_valid_sha256("abcd"));
    let expected_key = format!("blobs/aa/aa/{valid_sha}");
    assert_eq!(
        BlobMeta::r2_key_for_sha256(&valid_sha).unwrap(),
        expected_key
    );
    assert!(matches!(
        BlobMeta::r2_key_for_sha256("bad"),
        Err(ModelError::InvalidSha256(_))
    ));

    let blob: BlobMeta = serde_json::from_value(json!({
        "sha256": valid_sha,
        "r2_key": expected_key,
        "mime_type": "application/octet-stream",
        "byte_size": 512,
        "is_encrypted": 1,
        "thumb_r2_key": null,
        "created_at": 1000
    }))
    .unwrap();
    assert!(blob.is_encrypted);

    let cfg = ConfigEntry {
        key: "theme.active".to_string(),
        value: json!({"preset": "atelier", "fontSize": 16}),
        revision: 4,
        updated_at: 5000,
    };
    assert_eq!(
        serde_json::from_str::<ConfigEntry>(&serde_json::to_string(&cfg).unwrap()).unwrap(),
        cfg
    );
}

#[test]
fn sync_and_auth_models_round_trip() {
    let entry = SyncLogEntry {
        seq: 42,
        entity_type: SyncEntityType::Item,
        entity_id: "item_1".to_string(),
        op: SyncOp::Upsert,
        payload: Some(json!({"folder_id": "fld_1", "revision": 2})),
        created_at: 1730000000000,
    };
    assert_eq!(
        serde_json::from_str::<SyncLogEntry>(&serde_json::to_string(&entry).unwrap()).unwrap(),
        entry
    );

    let mut mutation: PushMutation = serde_json::from_value(json!({
        "client_mutation_id": "mut_01",
        "entity_type": "item",
        "entity_id": "item_1",
        "op": "upsert",
        "base_revision": 0,
        "permanent": 1,
        "data": {"kind": "markdown", "title": "Draft"}
    }))
    .unwrap();
    assert_eq!(mutation.permanent, Some(true));
    mutation.permanent = Some(false);
    let req = SyncPushRequest {
        mutations: vec![mutation],
    };
    let req_json = serde_json::to_string(&req).unwrap();
    assert_eq!(
        serde_json::from_str::<SyncPushRequest>(&req_json).unwrap(),
        req
    );

    let delta: SyncDeltaResponse = serde_json::from_value(json!({
        "since_seq": 0,
        "latest_seq": 42,
        "has_more": false,
        "entries": [entry],
        "entities": {
            "items": [{
                "id": "item_1",
                "folder_id": null,
                "kind": "markdown",
                "mime_type": "text/markdown",
                "title": "Draft",
                "content_inline": "hello",
                "blob_sha256": null,
                "blob_url": null,
                "byte_size": 5,
                "metadata": {},
                "extracted_text": null,
                "encryption_mode": "none",
                "encryption_meta": null,
                "ai_index_status": "pending",
                "revision": 1,
                "pinned": 0,
                "created_at": 1730000000000_i64,
                "updated_at": 1730000000000_i64,
                "deleted_at": null,
                "tags": [{"id": "tag_1", "name": "inbox", "color": null}]
            }],
            "folders": [],
            "tags": [],
            "config": []
        }
    }))
    .unwrap();
    assert_eq!(delta.entities.items.len(), 1);
    assert_eq!(delta.entities.items[0].tags.len(), 1);
    assert_eq!(
        serde_json::from_str::<SyncDeltaResponse>(&serde_json::to_string(&delta).unwrap()).unwrap(),
        delta
    );
    let empty_entities = SyncDeltaEntities::default();
    assert!(empty_entities.items.is_empty());

    let push_resp = SyncPushResponse {
        results: vec![json!({"status": "applied", "seq": 43})],
        conflicts: vec![],
        latest_seq: 43,
    };
    assert_eq!(
        serde_json::from_str::<SyncPushResponse>(&serde_json::to_string(&push_resp).unwrap())
            .unwrap(),
        push_resp
    );

    let vault = VaultParams {
        configured: true,
        vault_kdf_salt: Some("$argon2id$v=19$m=65536,t=3,p=1$AAAAAAAAAAAAAAAAAAAAAA".to_string()),
        vault_key_check: Some("v1.checktoken".to_string()),
        updated_at: 1730000000000,
    };
    assert_eq!(
        serde_json::from_str::<VaultParams>(&serde_json::to_string(&vault).unwrap()).unwrap(),
        vault
    );

    let share = PublicShare {
        slug: "abc123def".to_string(),
        item_id: "item_1".to_string(),
        has_password: true,
        expires_at: None,
        allow_download: true,
        created_at: 1730000000000,
        revoked_at: None,
        share_url: Some("/s/abc123def".to_string()),
    };
    assert_eq!(
        serde_json::from_str::<PublicShare>(&serde_json::to_string(&share).unwrap()).unwrap(),
        share
    );

    let neighbor = ItemLinkNeighbor {
        source_item_id: "a".to_string(),
        target_item_id: "b".to_string(),
        link_type: LinkType::Reference,
        context_snippet: None,
        item: LinkedItemSummary {
            id: "b".to_string(),
            title: "B".to_string(),
            kind: ItemKind::Plaintext,
            folder_id: None,
            updated_at: 1,
        },
    };
    let _ = neighbor;
    let _ = TagSummary {
        id: "t".to_string(),
        name: "n".to_string(),
        color: None,
    };
}

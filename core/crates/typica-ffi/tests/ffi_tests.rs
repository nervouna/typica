use std::sync::Arc;
use std::time::Instant;

use camino::Utf8PathBuf;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use typica_crypto::{KdfParams, encrypt_inline_item, setup_vault_credentials};
use typica_ffi::{
    FfiCommandInvocation, FfiCommandTarget, FfiEncryptionMode, FfiError, FfiItemCreate,
    FfiItemFilter, FfiItemKind, FfiItemPatch, FfiKeyModifiers, FfiKeymapEngine, FfiKeymapMode,
    FfiMarkdownDocument, FfiSyncConfig, FfiTextObjectKind, FfiTextObjectScope, FfiThemeAppearance,
    FfiVimMode, FfiVimMotion, FfiVimOperator, FfiVimTextObject, TypicaWorkspace,
    apply_json_patch_json, builtin_theme_presets, evaluate_jsonpath_json, extract_links,
    format_json, list_keymap_commands, query_jsonl_text, query_jsonl_viewport_from_file,
    query_xml_nodes, resolve_custom_theme_json, resolve_theme, sniff_jsonl_schema_from_file,
    validate_json,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemCreate, ItemKind,
};
use typica_storage::{LocalSearchQuery, Storage};
use uniffi_bindgen::bindings::{GenerateOptions, TargetLanguage, generate};

#[test]
fn ffi_workspace_lifecycle_cold_start_and_crud() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("workspace.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
        .expect("open workspace");

    let folder = ws
        .create_folder("Work".to_string(), None, false)
        .expect("create folder");
    assert_eq!(folder.name, "Work");

    let target = ws
        .create_item(
            FfiItemCreate {
                id: Some("item-target".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Design Doc".to_string(),
                content_inline: Some("Initial body".to_string()),
                folder_id: Some(folder.id.clone()),
                tag_names: vec!["architecture".to_string()],
                pinned: true,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create target");

    let source = ws
        .create_item(
            FfiItemCreate {
                id: Some("item-source".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Daily Note".to_string(),
                content_inline: Some("Check [[item-target]]".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create source");

    ws.set_last_open_item_id(Some(target.item.id.clone()))
        .expect("set last open");

    let patched = ws
        .patch_item(
            target.item.id.clone(),
            FfiItemPatch {
                title: None,
                content_inline: Some("Updated body with Tokyo Tower".to_string()),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: Some(vec!["architecture".to_string(), "spec".to_string()]),
                base_revision: 1,
            },
            "apple".to_string(),
        )
        .expect("patch item");
    assert_eq!(patched.item.revision, 2);
    assert_eq!(patched.tags.len(), 2);

    let backlinks = ws.get_backlinks(target.item.id.clone()).expect("backlinks");
    assert_eq!(backlinks.len(), 1);
    assert_eq!(backlinks[0].item.id, source.item.id);

    let revs = ws
        .list_item_revisions(target.item.id.clone())
        .expect("revs");
    assert_eq!(revs.len(), 2);

    let restored = ws
        .restore_item_revision(target.item.id.clone(), 1, "apple".to_string())
        .expect("restore");
    assert_eq!(restored.item.revision, 3);
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Initial body")
    );

    let listed = ws
        .list_items(FfiItemFilter {
            folder_id: None,
            kind: None,
            pinned_only: false,
            archived: None,
            include_deleted: false,
            limit: 50,
            offset: 0,
        })
        .expect("list items");
    assert_eq!(listed.len(), 2);

    drop(ws);

    let start = Instant::now();
    let reopened = TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("reopen");
    let snapshot = reopened
        .cold_start_snapshot(25)
        .expect("cold start snapshot");
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 500,
        "unexpectedly slow cold start: {elapsed:?}"
    );
    assert_eq!(snapshot.last_open_item_id.as_deref(), Some("item-target"));
    assert!(snapshot.last_open_item.is_some());
    assert_eq!(snapshot.recent_items.len(), 2);
    assert_eq!(snapshot.folders.len(), 1);
    assert!(snapshot.outbox_pending >= 4);

    let extra_tag = reopened
        .create_tag("review".to_string(), Some("#336699".to_string()))
        .expect("create tag");
    assert_eq!(extra_tag.name, "review");
    assert!(reopened.list_tags(None, false).expect("tags").len() >= 3);
    reopened
        .set_config("theme.active".to_string(), "\"dark\"".to_string(), None)
        .expect("set config");
    assert_eq!(
        reopened
            .get_config("theme.active".to_string())
            .expect("get config")
            .as_deref(),
        Some("\"dark\"")
    );
    reopened
        .delete_item(source.item.id, false, "apple".to_string())
        .expect("delete item");
    assert_eq!(
        reopened
            .list_items(FfiItemFilter {
                folder_id: None,
                kind: None,
                pinned_only: false,
                archived: None,
                include_deleted: false,
                limit: 50,
                offset: 0,
            })
            .expect("list after delete")
            .len(),
        1
    );
}

#[test]
fn ffi_search_e2ee_vault_and_pin() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open in memory");

    let setup = ws
        .setup_vault("master-pass-123".to_string())
        .expect("setup vault");
    assert!(!setup.recovery_key_mnemonic.is_empty());
    assert!(ws.is_vault_unlocked());

    let vault_item = ws
        .create_item(
            FfiItemCreate {
                id: Some("e2ee-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Encrypted Secret".to_string(),
                content_inline: Some("SuperSecretKey42 東京秘密".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create e2ee");
    assert_eq!(vault_item.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(vault_item.item.title, "Encrypted Secret");

    let unlocked_hits = ws
        .search("SuperSecretKey42".to_string(), None, None, 20, 0)
        .expect("unlocked search");
    assert_eq!(unlocked_hits.len(), 1);
    assert!(unlocked_hits[0].from_vault);

    let cjk_hits = ws
        .search("東京秘密".to_string(), None, None, 20, 0)
        .expect("unlocked cjk search");
    assert_eq!(cjk_hits.len(), 1);

    ws.lock_vault();
    assert!(!ws.is_vault_unlocked());

    let locked_hits = ws
        .search("SuperSecretKey42".to_string(), None, None, 20, 0)
        .expect("locked search");
    assert!(locked_hits.is_empty());

    let wrong = ws.unlock_vault("wrong".to_string()).expect("unlock wrong");
    assert!(!wrong);
    assert!(
        ws.unlock_vault("master-pass-123".to_string())
            .expect("unlock ok")
    );
    let reunlocked_hits = ws
        .search("SuperSecretKey42".to_string(), None, None, 20, 0)
        .expect("reunlocked search");
    assert_eq!(reunlocked_hits.len(), 1);

    ws.set_local_pin("9527".to_string()).expect("set pin");
    assert!(ws.verify_local_pin("9527".to_string()).expect("verify ok"));
    assert!(!ws.verify_local_pin("0000".to_string()).expect("verify bad"));
}

#[test]
fn ffi_formats_keymap_and_themes() {
    let doc = FfiMarkdownDocument::parse("# Heading\nHello *w* 🌍".to_string());
    assert!(!doc.blocks().is_empty());
    let update = doc
        .apply_utf16_edit(10, 15, "Typica".to_string())
        .expect("utf16 edit");
    assert!(update.source.contains("Typica"));

    assert!(validate_json(r#"{"a":1}"#.to_string()).is_ok());
    assert!(validate_json("{bad".to_string()).is_err());
    let pretty = format_json(r#"{"a":1}"#.to_string(), true).expect("format json");
    assert!(pretty.contains('\n'));
    let jp = evaluate_jsonpath_json(
        r#"{"items":[{"x":1},{"x":2}]}"#.to_string(),
        "$.items[*].x".to_string(),
    )
    .expect("jsonpath");
    assert_eq!(jp, "[1,2]");
    let patched = apply_json_patch_json(
        r#"{"a":1}"#.to_string(),
        r#"[{"op":"add","path":"/b","value":2}]"#.to_string(),
    )
    .expect("json patch");
    assert!(patched.contains("\"b\":2") || patched.contains("\"b\": 2"));

    let dir = TempDir::new().expect("tempdir");
    let jsonl_path = dir.path().join("data.jsonl");
    std::fs::write(
        &jsonl_path,
        "{\"id\":1,\"kind\":\"a\"}\n{\"id\":2,\"kind\":\"b\"}\n",
    )
    .expect("write jsonl");
    let vp = query_jsonl_viewport_from_file(
        jsonl_path.to_string_lossy().to_string(),
        1,
        1,
        vec!["id".to_string()],
    )
    .expect("viewport");
    assert_eq!(vp.total_lines, 2);
    assert_eq!(vp.rows.len(), 1);

    let filtered = query_jsonl_text(
        "{\"id\":1,\"kind\":\"a\"}\n{\"id\":2,\"kind\":\"b\"}\n".to_string(),
        Some("kind".to_string()),
        Some("eq".to_string()),
        Some("b".to_string()),
        vec!["id".to_string()],
        0,
        10,
    )
    .expect("query_jsonl_text");
    assert_eq!(filtered.rows.len(), 1);

    let schema =
        sniff_jsonl_schema_from_file(jsonl_path.to_string_lossy().to_string(), 10).expect("schema");
    assert!(schema.iter().any(|f| f.path == "kind"));

    let xml = query_xml_nodes(
        "<root><n id=\"1\">hi</n></root>".to_string(),
        "//n".to_string(),
    )
    .expect("xml");
    assert_eq!(xml.len(), 1);
    assert_eq!(xml[0].text, "hi");

    let links = extract_links("See [[target-note]] and ![[photo.png]]".to_string());
    assert_eq!(links.len(), 2);

    let cmds = list_keymap_commands();
    assert!(!cmds.is_empty());
    let km = FfiKeymapEngine::new(FfiKeymapMode::Vim);
    assert_eq!(km.vim_mode(), FfiVimMode::Normal);
    let out = km
        .process_key(
            "i".to_string(),
            FfiKeyModifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
            },
        )
        .expect("process key");
    assert!(out.consumed);
    assert_eq!(km.vim_mode(), FfiVimMode::Insert);

    let presets = builtin_theme_presets();
    assert!(presets.len() >= 3);
    let dark = resolve_theme("dark".to_string()).expect("resolve dark");
    assert_eq!(dark.appearance, FfiThemeAppearance::Dark);
    let custom = resolve_custom_theme_json(
        r##"{"id":"custom","name":"Custom","appearance":"light","base":"light","colors":{"semantic":{"accent":"#ff0000"}}}"##.to_string(),
    )
    .expect("custom theme");
    assert_eq!(custom.tokens.accent, "#ff0000");
}

#[test]
fn ffi_sync_triggers_against_mock_server() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open in memory");

    ws.create_item(
        FfiItemCreate {
            id: Some("local-sync-1".to_string()),
            kind: FfiItemKind::Markdown,
            title: "Local Sync Note".to_string(),
            content_inline: Some("Body".to_string()),
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        "apple".to_string(),
    )
    .expect("create item");

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send");
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first = req.lines().next().unwrap_or("");
                    let body = if first.contains("/v1/sync/push") {
                        json!({
                            "results": [{
                                "client_mutation_id": extract_first_cid(&req),
                                "status": "applied",
                                "replayed": false,
                                "entity_type": "item",
                                "entity_id": "local-sync-1",
                                "op": "upsert",
                                "revision": 1,
                                "seq": 1
                            }],
                            "conflicts": [],
                            "latest_seq": 1
                        })
                    } else {
                        json!({
                            "since_seq": 0,
                            "latest_seq": 1,
                            "has_more": false,
                            "entries": [],
                            "entities": {
                                "items": [],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    };
                    let s = serde_json::to_string(&body).expect("json");
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        s.len(),
                        s
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });

    let base_url = rx.recv().expect("base url");
    ws.configure_sync(FfiSyncConfig {
        base_url,
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-test".to_string()),
    })
    .expect("configure sync");

    let report = ws.sync_now().expect("sync now");
    assert_eq!(report.pushed_acked, 1);
    assert_eq!(report.outbox_pending, 0);
}

fn extract_first_cid(raw_http: &str) -> String {
    let body = raw_http.split("\r\n\r\n").nth(1).unwrap_or("{}");
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    v["mutations"][0]["client_mutation_id"]
        .as_str()
        .unwrap_or("cid")
        .to_string()
}

#[test]
fn ffi_uniffi_swift_binding_generation_check() {
    let out_dir = TempDir::new().expect("tempdir");
    let out_utf8 = Utf8PathBuf::from_path_buf(out_dir.path().to_path_buf()).expect("utf8 path");
    generate(GenerateOptions {
        languages: vec![TargetLanguage::Swift],
        source: Utf8PathBuf::from("src:typica_ffi"),
        out_dir: out_utf8,
        crate_filter: Some("typica_ffi".to_string()),
        ..Default::default()
    })
    .expect("generate swift bindings");

    let swift_file = out_dir.path().join("typica_ffi.swift");
    let swift_src = std::fs::read_to_string(&swift_file).expect("read generated swift");
    assert!(swift_src.contains("class TypicaWorkspace"));
    assert!(swift_src.contains("class FfiKeymapEngine"));
    assert!(swift_src.contains("struct FfiCommandInvocation"));
    assert!(swift_src.contains("class FfiMarkdownDocument"));
    assert!(swift_src.contains("builtinThemePresets"));
    assert!(out_dir.path().join("typica_ffiFFI.h").exists());
    assert!(out_dir.path().join("typica_ffiFFI.modulemap").exists());

    if cfg!(target_os = "macos") {
        let output = std::process::Command::new("swiftc")
            .arg("-parse")
            .arg(&swift_file)
            .output()
            .expect("run swiftc");
        assert!(
            output.status.success(),
            "swiftc -parse failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _: Arc<FfiMarkdownDocument>;
}

#[test]
fn ffi_setup_vault_rejects_repeated_setup_and_preserves_credentials() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("vault-repeat.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
        .expect("open workspace");
    let setup = ws
        .setup_vault("initial-passphrase-123".to_string())
        .expect("initial setup");

    let created = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-e2ee-keep".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Kept Secret".to_string(),
                content_inline: Some("VaultSecretPayload91".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create encrypted item");
    assert_eq!(created.item.encryption_mode, FfiEncryptionMode::E2eeV1);

    let repeat_unlocked = ws.setup_vault("attacker-pass-1".to_string());
    assert!(matches!(repeat_unlocked, Err(FfiError::Conflict { .. })));

    ws.lock_vault();
    let repeat_locked = ws.setup_vault("attacker-pass-2".to_string());
    assert!(matches!(repeat_locked, Err(FfiError::Conflict { .. })));
    drop(ws);

    let raw_storage = Storage::open(&db_path).expect("open storage");
    assert_eq!(
        raw_storage
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .as_deref(),
        Some(setup.vault_kdf_salt.as_str())
    );
    assert_eq!(
        raw_storage
            .get_sync_state("vault_key_check")
            .expect("check")
            .as_deref(),
        Some(setup.vault_key_check.as_str())
    );
    drop(raw_storage);

    let reopened = TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("reopen");
    assert!(
        !reopened
            .unlock_vault("attacker-pass-1".to_string())
            .expect("wrong unlock")
    );
    assert!(
        reopened
            .unlock_vault("initial-passphrase-123".to_string())
            .expect("original unlock")
    );
    let fetched = reopened
        .get_item("ffi-e2ee-keep".to_string())
        .expect("get item")
        .expect("item exists");
    assert_eq!(fetched.item.title, "Kept Secret");
    assert_eq!(
        fetched.item.content_inline.as_deref(),
        Some("VaultSecretPayload91")
    );

    let unconfigured_dir = TempDir::new().expect("tempdir 2");
    let orphan_db = unconfigured_dir
        .path()
        .join("orphan-e2ee.db")
        .to_string_lossy()
        .to_string();
    let orphan_blobs = unconfigured_dir
        .path()
        .join("blobs")
        .to_string_lossy()
        .to_string();
    let orphan_storage = Storage::open(&orphan_db).expect("open orphan");
    let bundle =
        setup_vault_credentials("origin-pass", KdfParams::interactive()).expect("vault creds");
    let enc = encrypt_inline_item(&bundle.vmk, "vk_1", "orphan-1", "Orphan", Some("Body"))
        .expect("encrypt");
    orphan_storage
        .create_item(
            ItemCreate {
                id: Some("orphan-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc.encryption_meta).expect("meta")),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .expect("create orphan item");
    drop(orphan_storage);

    let orphan_ws = TypicaWorkspace::open(orphan_db.clone(), orphan_blobs, 8 * 1024 * 1024)
        .expect("open orphan ws");
    let err = orphan_ws.setup_vault("new-pass".to_string());
    assert!(matches!(err, Err(FfiError::Conflict { .. })));
    drop(orphan_ws);

    let verify_orphan = Storage::open(&orphan_db).expect("verify orphan");
    assert!(
        verify_orphan
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .is_none()
    );
    assert!(
        verify_orphan
            .get_sync_state("vault_key_check")
            .expect("check")
            .is_none()
    );
}

#[test]
fn ffi_patch_item_and_restore_preserve_vault_isolation_across_moves() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("vault-move.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    ws.setup_vault("move-vault-pass".to_string())
        .expect("setup vault");

    let inbox = ws
        .create_folder("Inbox".to_string(), None, false)
        .expect("inbox");
    let vault = ws
        .create_folder("Vault".to_string(), None, true)
        .expect("vault");
    let vault_sub = ws
        .create_folder("VaultSub".to_string(), Some(vault.id.clone()), false)
        .expect("vault sub");

    let target_plain = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-plain-target".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Plain Target".to_string(),
                content_inline: Some("Mentions [[ffi-move-me]]".to_string()),
                folder_id: Some(inbox.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create target");

    let created = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-move-me".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Plain Move Title".to_string(),
                content_inline: Some("SensitiveMovePhrase77 [[ffi-plain-target]]".to_string()),
                folder_id: Some(inbox.id.clone()),
                tag_names: vec!["private".to_string()],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create move item");
    assert_eq!(created.item.encryption_mode, FfiEncryptionMode::None);

    ws.lock_vault();
    let locked_move = ws.patch_item(
        created.item.id.clone(),
        FfiItemPatch {
            title: None,
            content_inline: None,
            clear_content: false,
            folder_id: Some(vault.id.clone()),
            clear_folder: false,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: 1,
        },
        "apple".to_string(),
    );
    assert!(matches!(locked_move, Err(FfiError::VaultLocked { .. })));

    let locked_sub_move = ws.patch_item(
        created.item.id.clone(),
        FfiItemPatch {
            title: None,
            content_inline: None,
            clear_content: false,
            folder_id: Some(vault_sub.id.clone()),
            clear_folder: false,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: 1,
        },
        "apple".to_string(),
    );
    assert!(matches!(locked_sub_move, Err(FfiError::VaultLocked { .. })));

    assert!(
        ws.unlock_vault("move-vault-pass".to_string())
            .expect("unlock")
    );
    let moved_in = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: None,
                content_inline: None,
                clear_content: false,
                folder_id: Some(vault_sub.id.clone()),
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: 1,
            },
            "apple".to_string(),
        )
        .expect("move into vault while unlocked");
    assert_eq!(moved_in.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(moved_in.item.title, "Plain Move Title");
    assert_eq!(
        moved_in.item.content_inline.as_deref(),
        Some("SensitiveMovePhrase77 [[ffi-plain-target]]")
    );

    let vault_hits = ws
        .search("SensitiveMovePhrase77".to_string(), None, None, 20, 0)
        .expect("unlocked search");
    assert_eq!(vault_hits.len(), 1);
    assert!(vault_hits[0].from_vault);

    let storage = Storage::open(&db_path).expect("open storage");
    let raw_row = storage
        .get_item(&created.item.id)
        .expect("get raw")
        .expect("exists");
    assert_eq!(raw_row.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw_row.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert_ne!(
        raw_row.content_inline.as_deref(),
        Some("SensitiveMovePhrase77 [[ffi-plain-target]]")
    );
    assert_eq!(raw_row.ai_index_status, AiIndexStatus::Disabled);
    assert_eq!(
        storage
            .raw_fts_count_for_item(&created.item.id)
            .expect("fts count"),
        0
    );
    assert!(
        storage
            .search_fts(&LocalSearchQuery::new("SensitiveMovePhrase77"))
            .expect("search fts")
            .results
            .is_empty()
    );
    assert!(
        storage
            .get_outgoing_links(&created.item.id)
            .expect("outgoing")
            .is_empty()
    );
    assert!(
        storage
            .get_backlinks(&created.item.id)
            .expect("backlinks")
            .is_empty()
    );
    assert!(
        storage
            .get_outgoing_links(&target_plain.item.id)
            .expect("target outgoing")
            .is_empty()
    );
    let outbox = storage
        .peek_outbox(50, i64::MAX)
        .expect("peek outbox")
        .into_iter()
        .filter(|m| m.entity_id.as_deref() == Some(created.item.id.as_str()))
        .collect::<Vec<_>>();
    let latest_outbox = outbox.last().expect("latest outbox");
    let data = latest_outbox.data.as_ref().expect("data");
    assert_eq!(data["title"], ENCRYPTED_TITLE_PLACEHOLDER);
    assert_eq!(data["encryption_mode"], "e2ee_v1");

    let blob_sha = "a".repeat(64);
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: blob_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&blob_sha).expect("r2 key"),
            mime_type: "image/png".to_string(),
            byte_size: 16,
            is_encrypted: false,
            thumb_r2_key: None,
            created_at: 100,
        })
        .expect("blob meta");
    storage
        .create_item(
            ItemCreate {
                id: Some("ffi-blob-plain".to_string()),
                kind: ItemKind::Image,
                title: Some("Blob Img".to_string()),
                content_inline: None,
                blob_sha256: Some(blob_sha),
                mime_type: Some("image/png".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(inbox.id.clone()),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "apple",
            100,
        )
        .expect("create blob item");
    drop(storage);

    let blob_move = ws.patch_item(
        "ffi-blob-plain".to_string(),
        FfiItemPatch {
            title: None,
            content_inline: None,
            clear_content: false,
            folder_id: Some(vault.id.clone()),
            clear_folder: false,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: 1,
        },
        "apple".to_string(),
    );
    assert!(matches!(blob_move, Err(FfiError::InvalidInput { .. })));

    ws.lock_vault();
    let locked_restore = ws.restore_item_revision(created.item.id.clone(), 1, "apple".to_string());
    assert!(matches!(locked_restore, Err(FfiError::VaultLocked { .. })));
    let locked_move_out = ws.patch_item(
        created.item.id.clone(),
        FfiItemPatch {
            title: None,
            content_inline: None,
            clear_content: false,
            folder_id: None,
            clear_folder: true,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: 2,
        },
        "apple".to_string(),
    );
    assert!(matches!(locked_move_out, Err(FfiError::VaultLocked { .. })));

    assert!(
        ws.unlock_vault("move-vault-pass".to_string())
            .expect("unlock again")
    );
    let restored = ws
        .restore_item_revision(created.item.id.clone(), 1, "apple".to_string())
        .expect("restore revision 1 inside vault");
    assert_eq!(restored.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(restored.item.title, "Plain Move Title");

    let moved_out = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: None,
                content_inline: None,
                clear_content: false,
                folder_id: None,
                clear_folder: true,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: restored.item.revision,
            },
            "apple".to_string(),
        )
        .expect("move out keeps encryption");
    assert_eq!(moved_out.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert!(moved_out.item.folder_id.is_none());

    let verify_storage = Storage::open(&db_path).expect("verify storage");
    assert_eq!(
        verify_storage
            .raw_fts_count_for_item(&created.item.id)
            .expect("fts"),
        0
    );
}

#[test]
fn ffi_keymap_preserves_command_invocation_arguments() {
    let mods = FfiKeyModifiers {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
    let send = |km: &FfiKeymapEngine, keys: &[&str]| -> Vec<FfiCommandInvocation> {
        let mut last = Vec::new();
        for key in keys {
            let out = km
                .process_key((*key).to_string(), mods)
                .expect("process key");
            if !out.invocations.is_empty() {
                last = out.invocations;
            }
        }
        last
    };

    let km = FfiKeymapEngine::new(FfiKeymapMode::Vim);

    let count_down = send(&km, &["3", "j"]);
    assert_eq!(count_down.len(), 1);
    assert_eq!(count_down[0].command_id, "vim.move_down");
    assert_eq!(count_down[0].count, 3);
    assert_eq!(count_down[0].operator, None);
    assert_eq!(
        count_down[0].target,
        Some(FfiCommandTarget::Motion {
            motion: FfiVimMotion::Down
        })
    );

    let reg_dw = send(&km, &["\"", "a", "d", "w"]);
    assert_eq!(reg_dw.len(), 1);
    assert_eq!(reg_dw[0].command_id, "vim.delete_motion");
    assert_eq!(reg_dw[0].count, 1);
    assert_eq!(reg_dw[0].register.as_deref(), Some("a"));
    assert_eq!(reg_dw[0].operator, Some(FfiVimOperator::Delete));
    assert_eq!(
        reg_dw[0].target,
        Some(FfiCommandTarget::Motion {
            motion: FfiVimMotion::WordForward
        })
    );

    let reg_de = send(&km, &["d", "e"]);
    assert_eq!(reg_de.len(), 1);
    assert_eq!(reg_de[0].command_id, "vim.delete_motion");
    assert_eq!(reg_de[0].register, None);
    assert_eq!(reg_de[0].operator, Some(FfiVimOperator::Delete));
    assert_eq!(
        reg_de[0].target,
        Some(FfiCommandTarget::Motion {
            motion: FfiVimMotion::WordEnd
        })
    );
    assert_ne!(reg_dw[0].target, reg_de[0].target);

    let fx = send(&km, &["f", "x"]);
    assert_eq!(fx.len(), 1);
    assert_eq!(fx[0].command_id, "vim.find_char_forward");
    assert_eq!(fx[0].char_arg.as_deref(), Some("x"));
    assert_eq!(
        fx[0].target,
        Some(FfiCommandTarget::Motion {
            motion: FfiVimMotion::FindCharForward {
                ch: "x".to_string()
            }
        })
    );

    let fy = send(&km, &["f", "y"]);
    assert_eq!(fy.len(), 1);
    assert_eq!(fy[0].char_arg.as_deref(), Some("y"));
    assert_ne!(fx[0].target, fy[0].target);

    let ciw = send(&km, &["c", "i", "w"]);
    assert_eq!(ciw.len(), 1);
    assert_eq!(ciw[0].command_id, "vim.change_motion");
    assert_eq!(ciw[0].operator, Some(FfiVimOperator::Change));
    assert_eq!(
        ciw[0].target,
        Some(FfiCommandTarget::TextObject {
            text_object: FfiVimTextObject {
                scope: FfiTextObjectScope::Inner,
                kind: FfiTextObjectKind::Word,
            }
        })
    );
    let _ = send(&km, &["escape"]);

    let dd2 = send(&km, &["2", "d", "d"]);
    assert_eq!(dd2.len(), 1);
    assert_eq!(dd2[0].command_id, "vim.delete_line");
    assert_eq!(dd2[0].count, 2);
    assert_eq!(dd2[0].operator, Some(FfiVimOperator::Delete));
    assert_eq!(dd2[0].target, Some(FfiCommandTarget::Line));

    let ex = send(&km, &[":", "w", "q", "enter"]);
    assert_eq!(ex.len(), 1);
    assert_eq!(ex[0].command_id, "vim.ex_command");
    assert_eq!(ex[0].text_arg.as_deref(), Some("wq"));

    km.set_overrides_json(
        r#"{"version":1,"global":[{"keys":"ctrl+k","command":"editor.indent","args":{"spaces":4}}]}"#
            .to_string(),
    )
    .expect("set overrides");
    let custom = km
        .process_key(
            "k".to_string(),
            FfiKeyModifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        )
        .expect("custom override");
    assert_eq!(custom.invocations.len(), 1);
    assert_eq!(custom.invocations[0].command_id, "editor.indent");
    let parsed_args: Value = serde_json::from_str(
        custom.invocations[0]
            .args_json
            .as_deref()
            .expect("args_json"),
    )
    .expect("valid json args");
    assert_eq!(parsed_args, json!({ "spaces": 4 }));
}

#[test]
fn ffi_decrypts_encrypted_conflict_copies() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("ffi-conflict.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let passphrase = "conflict-ffi-pass";
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault creds");
    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "orig-vault-1",
        "Vault Conflict Title",
        Some("FfiConflictSecretBody88"),
    )
    .expect("encrypt");
    let mut conflict_meta = enc.encryption_meta.clone();
    conflict_meta.source_item_id = Some("orig-vault-1".to_string());

    let storage = Storage::open(&db_path).expect("open storage");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");
    storage
        .create_item(
            ItemCreate {
                id: Some("orig-vault-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc.encryption_meta).expect("meta")),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            90,
        )
        .expect("create orig item");
    storage
        .delete_item("orig-vault-1", false, "sync", 95)
        .expect("soft delete orig item");
    storage
        .create_item(
            ItemCreate {
                id: Some("conflict-vault-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_meta).expect("meta")),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            100,
        )
        .expect("create conflict item");
    drop(storage);

    let ws = TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("open ws");
    assert!(
        ws.unlock_vault(passphrase.to_string())
            .expect("unlock vault")
    );

    let fetched = ws
        .get_item("conflict-vault-1".to_string())
        .expect("get conflict item")
        .expect("exists");
    assert!(!fetched.item.decryption_locked);
    assert_eq!(fetched.item.revision, 2);
    assert_eq!(ws.outbox_pending_count().expect("outbox"), 1);
    assert_eq!(fetched.item.title, "Vault Conflict Title");
    assert_eq!(
        fetched.item.content_inline.as_deref(),
        Some("FfiConflictSecretBody88")
    );

    let listed = ws
        .list_items(FfiItemFilter {
            folder_id: None,
            kind: None,
            pinned_only: false,
            archived: None,
            include_deleted: false,
            limit: 50,
            offset: 0,
        })
        .expect("list items");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Vault Conflict Title");
    assert_eq!(
        listed[0].content_inline.as_deref(),
        Some("FfiConflictSecretBody88")
    );

    let hits = ws
        .search("FfiConflictSecretBody88".to_string(), None, None, 20, 0)
        .expect("search conflict");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id, "conflict-vault-1");

    let patched = ws
        .patch_item(
            "conflict-vault-1".to_string(),
            FfiItemPatch {
                title: Some("Resolved Conflict Title".to_string()),
                content_inline: Some("ResolvedBody99".to_string()),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: fetched.item.revision,
            },
            "apple".to_string(),
        )
        .expect("patch conflict item");
    assert_eq!(patched.item.revision, 3);
    assert_eq!(ws.outbox_pending_count().expect("outbox after patch"), 2);
    assert_eq!(patched.item.title, "Resolved Conflict Title");
    assert_eq!(
        patched.item.content_inline.as_deref(),
        Some("ResolvedBody99")
    );
}

#[test]
fn ffi_sync_pull_and_push_conflict_refresh_vault_index() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open in memory");
    let setup = ws
        .setup_vault("sync-vault-pass".to_string())
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("sync-vault-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let pulled_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "pulled-e2ee-1",
        "Pulled Vault Item",
        Some("DeltaPulledSecret11"),
    )
    .expect("enc pulled");
    let mut pulled_conflict_meta = pulled_enc.encryption_meta.clone();
    pulled_conflict_meta.source_item_id = Some("pulled-e2ee-1".to_string());
    let pulled_conflict_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "pulled-e2ee-1",
        "Pulled Conflict Copy",
        Some("DeltaPulledConflict22"),
    )
    .expect("enc pulled conflict");
    let mut conflict_meta_val = pulled_conflict_enc.encryption_meta.clone();
    conflict_meta_val.source_item_id = Some("pulled-e2ee-1".to_string());

    let local_conflict = ws
        .create_item(
            FfiItemCreate {
                id: Some("local-e2ee-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Local Draft".to_string(),
                content_inline: Some("LocalOldSecret33".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create local e2ee");
    assert_eq!(local_conflict.item.revision, 1);

    let winner_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "local-e2ee-1",
        "Server Winner",
        Some("ServerWinnerSecret44"),
    )
    .expect("enc winner");
    let push_conflict_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "local-e2ee-1",
        "Local Draft (Conflict)",
        Some("PushConflictCopy55"),
    )
    .expect("enc push conflict");
    let mut push_conflict_meta = push_conflict_enc.encryption_meta.clone();
    push_conflict_meta.source_item_id = Some("local-e2ee-1".to_string());

    let sync_now_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "sync-now-e2ee-1",
        "Sync Now Note",
        Some("SyncNowSecret66"),
    )
    .expect("enc sync now");

    let step = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let step_srv = step.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let current_step = step_srv.load(std::sync::atomic::Ordering::SeqCst);
                let pulled_enc = pulled_enc.clone();
                let pulled_conflict_enc = pulled_conflict_enc.clone();
                let conflict_meta_val = conflict_meta_val.clone();
                let winner_enc = winner_enc.clone();
                let push_conflict_enc = push_conflict_enc.clone();
                let push_conflict_meta = push_conflict_meta.clone();
                let sync_now_enc = sync_now_enc.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first = req.lines().next().unwrap_or("");
                    let body = if first.contains("/v1/sync/push") {
                        let req_body = req.split("\r\n\r\n").nth(1).unwrap_or("{}");
                        let parsed: Value = serde_json::from_str(req_body).unwrap_or_default();
                        let mutations = parsed["mutations"].as_array().cloned().unwrap_or_default();
                        let mut results = Vec::new();
                        for (idx, mutation) in mutations.iter().enumerate() {
                            let cid = mutation["client_mutation_id"]
                                .as_str()
                                .unwrap_or("cid")
                                .to_string();
                            let eid = mutation["entity_id"]
                                .as_str()
                                .unwrap_or("local-e2ee-1")
                                .to_string();
                            if eid == "local-e2ee-1" {
                                results.push(json!({
                                    "client_mutation_id": cid,
                                    "status": "conflict",
                                    "replayed": false,
                                    "entity_type": "item",
                                    "entity_id": "local-e2ee-1",
                                    "op": "upsert",
                                    "base_revision": 1,
                                    "current_revision": 2,
                                    "conflict_item_id": "push-conflict-copy-1",
                                    "current_item": {
                                        "id": "local-e2ee-1",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": winner_enc.content_inline,
                                        "folder_id": null,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": winner_enc.encryption_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 2,
                                        "created_at": 1700000000000_i64,
                                        "updated_at": 1700000000100_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    },
                                    "conflict_item": {
                                        "id": "push-conflict-copy-1",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": push_conflict_enc.content_inline,
                                        "folder_id": null,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": push_conflict_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000100_i64,
                                        "updated_at": 1700000000100_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    }
                                }));
                            } else {
                                results.push(json!({
                                    "client_mutation_id": cid,
                                    "status": "applied",
                                    "replayed": false,
                                    "entity_type": "item",
                                    "entity_id": eid,
                                    "op": "upsert",
                                    "revision": 2,
                                    "seq": 2 + idx
                                }));
                            }
                        }
                        json!({
                            "results": results,
                            "conflicts": [],
                            "latest_seq": 2
                        })
                    } else if current_step == 0 {
                        json!({
                            "since_seq": 0,
                            "latest_seq": 2,
                            "has_more": false,
                            "entries": [
                                {
                                    "seq": 1,
                                    "entity_type": "item",
                                    "entity_id": "pulled-e2ee-1",
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 1700000000000_i64
                                },
                                {
                                    "seq": 2,
                                    "entity_type": "item",
                                    "entity_id": "pulled-conflict-1",
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 1700000000010_i64
                                }
                            ],
                            "entities": {
                                "items": [
                                    {
                                        "id": "pulled-e2ee-1",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": pulled_enc.content_inline,
                                        "folder_id": null,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": pulled_enc.encryption_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000000_i64,
                                        "updated_at": 1700000000000_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    },
                                    {
                                        "id": "pulled-conflict-1",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": pulled_conflict_enc.content_inline,
                                        "folder_id": null,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": conflict_meta_val,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000010_i64,
                                        "updated_at": 1700000000010_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    }
                                ],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    } else if current_step == 1 {
                        json!({
                            "since_seq": 2,
                            "latest_seq": 3,
                            "has_more": false,
                            "entries": [
                                {
                                    "seq": 3,
                                    "entity_type": "item",
                                    "entity_id": "pulled-e2ee-1",
                                    "op": "delete",
                                    "payload": null,
                                    "created_at": 1700000000200_i64
                                }
                            ],
                            "entities": {
                                "items": [],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    } else {
                        json!({
                            "since_seq": 3,
                            "latest_seq": 4,
                            "has_more": false,
                            "entries": [
                                {
                                    "seq": 4,
                                    "entity_type": "item",
                                    "entity_id": "sync-now-e2ee-1",
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 1700000000300_i64
                                }
                            ],
                            "entities": {
                                "items": [
                                    {
                                        "id": "sync-now-e2ee-1",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": sync_now_enc.content_inline,
                                        "folder_id": null,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": sync_now_enc.encryption_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000300_i64,
                                        "updated_at": 1700000000300_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    }
                                ],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    };
                    let s = serde_json::to_string(&body).expect("json");
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        s.len(),
                        s
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });

    let base_url = rx.recv().expect("base url");
    ws.configure_sync(FfiSyncConfig {
        base_url,
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-test".to_string()),
    })
    .expect("configure sync");

    let pull1 = ws.pull_now().expect("pull 1");
    assert_eq!(pull1.pulled_changes, 2);

    let pulled_hits = ws
        .search("DeltaPulledSecret11".to_string(), None, None, 20, 0)
        .expect("search pulled");
    assert_eq!(pulled_hits.len(), 1);
    assert_eq!(pulled_hits[0].item_id, "pulled-e2ee-1");

    let pulled_conflict_hits = ws
        .search("DeltaPulledConflict22".to_string(), None, None, 20, 0)
        .expect("search pulled conflict");
    assert_eq!(pulled_conflict_hits.len(), 1);
    assert_eq!(pulled_conflict_hits[0].item_id, "pulled-conflict-1");

    step.store(1, std::sync::atomic::Ordering::SeqCst);
    let pull2 = ws.pull_now().expect("pull delete");
    assert_eq!(pull2.pulled_changes, 1);
    assert!(
        ws.search("DeltaPulledSecret11".to_string(), None, None, 20, 0)
            .expect("search after delete")
            .is_empty()
    );

    let push_rep = ws.push_now().expect("push conflict");
    assert_eq!(push_rep.pushed_rejected, 1);
    assert!(
        ws.search("LocalOldSecret33".to_string(), None, None, 20, 0)
            .expect("search old local")
            .is_empty()
    );
    let winner_hits = ws
        .search("ServerWinnerSecret44".to_string(), None, None, 20, 0)
        .expect("search winner");
    assert_eq!(winner_hits.len(), 1);
    assert_eq!(winner_hits[0].item_id, "local-e2ee-1");
    let conflict_copy_hits = ws
        .search("PushConflictCopy55".to_string(), None, None, 20, 0)
        .expect("search conflict copy");
    assert_eq!(conflict_copy_hits.len(), 1);
    assert_eq!(conflict_copy_hits[0].item_id, "push-conflict-copy-1");

    step.store(2, std::sync::atomic::Ordering::SeqCst);
    let sync_rep = ws.sync_now().expect("sync now");
    assert_eq!(sync_rep.pulled_changes, 1);
    let sync_now_hits = ws
        .search("SyncNowSecret66".to_string(), None, None, 20, 0)
        .expect("search sync now");
    assert_eq!(sync_now_hits.len(), 1);
    assert_eq!(sync_now_hits[0].item_id, "sync-now-e2ee-1");
}

#[test]
fn ffi_concurrent_vault_mutations_and_sync_refresh_preserve_search_index() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open in memory");
    let setup = ws
        .setup_vault("concurrent-vault-pass".to_string())
        .expect("setup vault");
    let vmk =
        typica_crypto::derive_vault_master_key("concurrent-vault-pass", &setup.vault_kdf_salt)
            .expect("derive vmk");

    for i in 0..160 {
        ws.create_item(
            FfiItemCreate {
                id: Some(format!("conc-seed-{i}")),
                kind: FfiItemKind::Markdown,
                title: format!("Seed Vault Note {i}"),
                content_inline: Some(format!("SeedVaultBody{i}")),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create seed item");
    }

    let mut_count = 16usize;
    for i in 0..mut_count {
        ws.create_item(
            FfiItemCreate {
                id: Some(format!("conc-patch-{i}")),
                kind: FfiItemKind::Markdown,
                title: format!("Patch Target {i}"),
                content_inline: Some(format!("OldPatchToken{i:03}")),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create patch target");

        ws.create_item(
            FfiItemCreate {
                id: Some(format!("conc-delete-{i}")),
                kind: FfiItemKind::Markdown,
                title: format!("Delete Target {i}"),
                content_inline: Some(format!("DeleteVictimToken{i:03}")),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create delete target");
    }

    let pull_rounds = 12usize;
    let pulled_payloads: Vec<_> = (0..pull_rounds)
        .map(|round| {
            let item_id = format!("conc-pulled-{round}");
            let enc = encrypt_inline_item(
                &vmk,
                "vk_1",
                &item_id,
                &format!("Pulled Concurrent Note {round}"),
                Some(&format!("ConcurrentPulledToken{round:03}")),
            )
            .expect("encrypt pulled item");
            (item_id, enc)
        })
        .collect();

    let (tx, rx) = std::sync::mpsc::channel();
    let server_handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send");
            for (round, (item_id, enc)) in pulled_payloads.iter().enumerate() {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf).await;
                let seq = (round + 1) as i64;
                let ts = 1700000100000_i64 + seq;
                let body = json!({
                    "since_seq": round as i64,
                    "latest_seq": seq,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": seq,
                            "entity_type": "item",
                            "entity_id": item_id,
                            "op": "upsert",
                            "payload": null,
                            "created_at": ts
                        }
                    ],
                    "entities": {
                        "items": [
                            {
                                "id": item_id,
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                "content_inline": enc.content_inline,
                                "folder_id": null,
                                "encryption_mode": "e2ee_v1",
                                "encryption_meta": enc.encryption_meta,
                                "ai_index_status": "disabled",
                                "pinned": false,
                                "revision": 1,
                                "created_at": ts,
                                "updated_at": ts,
                                "deleted_at": null,
                                "tags": [],
                                "backlinks": [],
                                "outgoing_links": []
                            }
                        ],
                        "folders": [],
                        "tags": [],
                        "config": []
                    }
                });
                let s = serde_json::to_string(&body).expect("json");
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    s.len(),
                    s
                );
                let _ = stream.write_all(raw.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
    });

    let base_url = rx.recv().expect("base url");
    ws.configure_sync(FfiSyncConfig {
        base_url,
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-test".to_string()),
    })
    .expect("configure sync");

    let start_barrier = Arc::new(std::sync::Barrier::new(2));
    std::thread::scope(|scope| {
        let ws_pull = ws.clone();
        let barrier_pull = start_barrier.clone();
        scope.spawn(move || {
            barrier_pull.wait();
            for _ in 0..pull_rounds {
                let rep = ws_pull.pull_now().expect("concurrent pull_now");
                assert_eq!(rep.pulled_changes, 1);
            }
        });

        let ws_mut = ws.clone();
        let barrier_mut = start_barrier.clone();
        scope.spawn(move || {
            barrier_mut.wait();
            for i in 0..mut_count {
                ws_mut
                    .create_item(
                        FfiItemCreate {
                            id: Some(format!("conc-create-{i}")),
                            kind: FfiItemKind::Markdown,
                            title: format!("Created Note {i}"),
                            content_inline: Some(format!("ConcurrentCreatedToken{i:03}")),
                            folder_id: None,
                            tag_names: vec![],
                            pinned: false,
                            encrypt: true,
                        },
                        "apple".to_string(),
                    )
                    .expect("concurrent create_item");
                std::thread::yield_now();

                ws_mut
                    .patch_item(
                        format!("conc-patch-{i}"),
                        FfiItemPatch {
                            title: None,
                            content_inline: Some(format!("NewPatchToken{i:03}")),
                            clear_content: false,
                            folder_id: None,
                            clear_folder: false,
                            pinned: None,
                            archived: None,
                            tag_names: None,
                            base_revision: 1,
                        },
                        "apple".to_string(),
                    )
                    .expect("concurrent patch_item");
                std::thread::yield_now();

                ws_mut
                    .delete_item(format!("conc-delete-{i}"), false, "apple".to_string())
                    .expect("concurrent delete_item");
                std::thread::yield_now();
            }
        });
    });

    server_handle.join().expect("server thread join");

    for i in 0..mut_count {
        let created_hits = ws
            .search(format!("ConcurrentCreatedToken{i:03}"), None, None, 20, 0)
            .expect("search created");
        assert_eq!(created_hits.len(), 1);
        assert_eq!(created_hits[0].item_id, format!("conc-create-{i}"));

        let old_patch_hits = ws
            .search(format!("OldPatchToken{i:03}"), None, None, 20, 0)
            .expect("search old patched");
        assert!(old_patch_hits.is_empty());

        let new_patch_hits = ws
            .search(format!("NewPatchToken{i:03}"), None, None, 20, 0)
            .expect("search new patched");
        assert_eq!(new_patch_hits.len(), 1);
        assert_eq!(new_patch_hits[0].item_id, format!("conc-patch-{i}"));

        let deleted_hits = ws
            .search(format!("DeleteVictimToken{i:03}"), None, None, 20, 0)
            .expect("search deleted");
        assert!(deleted_hits.is_empty());
    }

    for round in 0..pull_rounds {
        let pulled_hits = ws
            .search(
                format!("ConcurrentPulledToken{round:03}"),
                None,
                None,
                20,
                0,
            )
            .expect("search pulled");
        assert_eq!(pulled_hits.len(), 1);
        assert_eq!(pulled_hits[0].item_id, format!("conc-pulled-{round}"));
    }
}

#[test]
fn ffi_rejects_cross_folder_and_unauthenticated_conflict_aliases() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("ffi-cross-folder.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open ws");
    let passphrase = "ffi-cross-folder-pass";
    let setup = ws.setup_vault(passphrase.to_string()).expect("setup vault");
    let vmk =
        typica_crypto::derive_vault_master_key(passphrase, &setup.vault_kdf_salt).expect("vmk");

    let folder_a = ws
        .create_folder("Folder A".to_string(), None, true)
        .expect("folder a");
    let folder_b = ws
        .create_folder("Folder B".to_string(), None, true)
        .expect("folder b");

    let secret_b = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-b-secret".to_string()),
                kind: FfiItemKind::Markdown,
                title: "SecretBTitle".to_string(),
                content_inline: Some("FfiExfilSecretToken777".to_string()),
                folder_id: Some(folder_b.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create b secret");

    let _orig_a = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-a-orig".to_string()),
                kind: FfiItemKind::Markdown,
                title: "OrigATitle".to_string(),
                content_inline: Some("FfiOrigAToken111".to_string()),
                folder_id: Some(folder_a.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create a orig");

    let storage = Storage::open(&db_path).expect("open storage");
    let raw_b = storage
        .get_item(&secret_b.item.id)
        .expect("get b")
        .expect("exists");
    let mut spoof_meta: typica_crypto::EncryptionMeta =
        serde_json::from_value(raw_b.encryption_meta.clone().expect("meta")).expect("parse meta");
    spoof_meta.source_item_id = Some(secret_b.item.id.clone());

    let same_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "ffi-a-orig",
        "LegitConflictATitle",
        Some("FfiLegitConflictToken222"),
    )
    .expect("enc same");
    let mut same_meta = same_enc.encryption_meta.clone();
    same_meta.source_item_id = Some("ffi-a-orig".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("ffi-a-conflict".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: same_enc.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": "ffi-a-orig" })),
                extracted_text: None,
                folder_id: Some(folder_a.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&same_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            200,
        )
        .expect("create same conflict");

    let pulled_legit_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "ffi-a-orig",
        "PulledLegitConflictTitle",
        Some("FfiPulledLegitToken333"),
    )
    .expect("enc pulled legit");
    let mut pulled_legit_meta = pulled_legit_enc.encryption_meta.clone();
    pulled_legit_meta.source_item_id = Some("ffi-a-orig".to_string());

    let missing_enc = encrypt_inline_item(
        &vmk,
        "vk_1",
        "missing-source-item",
        "MissingSrcTitle",
        Some("FfiMissingSrcToken444"),
    )
    .expect("enc missing");
    let mut missing_meta = missing_enc.encryption_meta.clone();
    missing_meta.source_item_id = Some("missing-source-item".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("ffi-a-missing".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: missing_enc.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(folder_a.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&missing_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            201,
        )
        .expect("create missing spoof");
    drop(storage);

    let step = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let step_srv = step.clone();
    let folder_a_id = folder_a.id.clone();
    let raw_b_content = raw_b.content_inline.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let cur_step = step_srv.load(std::sync::atomic::Ordering::SeqCst);
                let folder_a_id = folder_a_id.clone();
                let raw_b_content = raw_b_content.clone();
                let spoof_meta = spoof_meta.clone();
                let pulled_legit_enc = pulled_legit_enc.clone();
                let pulled_legit_meta = pulled_legit_meta.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = stream.read(&mut buf).await;
                    let body = if cur_step == 0 {
                        json!({
                            "since_seq": 0,
                            "latest_seq": 2,
                            "has_more": false,
                            "entries": [
                                {
                                    "seq": 1,
                                    "entity_type": "item",
                                    "entity_id": "ffi-a-spoof",
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 1700000000100_i64
                                },
                                {
                                    "seq": 2,
                                    "entity_type": "item",
                                    "entity_id": "ffi-a-pulled-conflict",
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 1700000000101_i64
                                }
                            ],
                            "entities": {
                                "items": [
                                    {
                                        "id": "ffi-a-spoof",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": raw_b_content,
                                        "folder_id": folder_a_id,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": spoof_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000100_i64,
                                        "updated_at": 1700000000100_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    },
                                    {
                                        "id": "ffi-a-pulled-conflict",
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                        "content_inline": pulled_legit_enc.content_inline,
                                        "folder_id": folder_a_id,
                                        "encryption_mode": "e2ee_v1",
                                        "encryption_meta": pulled_legit_meta,
                                        "ai_index_status": "disabled",
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 1700000000101_i64,
                                        "updated_at": 1700000000101_i64,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    }
                                ],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    } else {
                        json!({
                            "since_seq": 2,
                            "latest_seq": 3,
                            "has_more": false,
                            "entries": [
                                {
                                    "seq": 3,
                                    "entity_type": "item",
                                    "entity_id": "ffi-a-orig",
                                    "op": "delete",
                                    "payload": null,
                                    "created_at": 1700000000200_i64
                                }
                            ],
                            "entities": {
                                "items": [],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    };
                    let s = serde_json::to_string(&body).expect("json");
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        s.len(),
                        s
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });

    let base_url = rx.recv().expect("base url");
    ws.configure_sync(FfiSyncConfig {
        base_url,
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-test".to_string()),
    })
    .expect("configure sync");

    let pull1 = ws.pull_now().expect("pull 1");
    assert_eq!(pull1.pulled_changes, 2);

    assert!(ws.get_item("ffi-a-conflict".to_string()).is_ok());

    step.store(1, std::sync::atomic::Ordering::SeqCst);
    let _ = ws.pull_now().expect("pull delete orig");

    let rekeyed_pulled = ws
        .get_item("ffi-a-pulled-conflict".to_string())
        .expect("get rekeyed pulled conflict")
        .expect("exists");
    assert_eq!(rekeyed_pulled.item.title, "PulledLegitConflictTitle");
    assert_eq!(
        rekeyed_pulled.item.content_inline.as_deref(),
        Some("FfiPulledLegitToken333")
    );

    let spoof_get = ws.get_item("ffi-a-spoof".to_string());
    assert!(
        matches!(spoof_get, Err(FfiError::Auth { .. })),
        "expected Auth error for cross-folder spoof, got {spoof_get:?}"
    );

    let missing_get = ws.get_item("ffi-a-missing".to_string());
    assert!(
        matches!(missing_get, Err(FfiError::Auth { .. })),
        "expected Auth error for missing-source spoof, got {missing_get:?}"
    );

    let spoof_patch = ws.patch_item(
        "ffi-a-spoof".to_string(),
        FfiItemPatch {
            title: Some("Exfil".to_string()),
            content_inline: None,
            clear_content: false,
            folder_id: None,
            clear_folder: false,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: 1,
        },
        "apple".to_string(),
    );
    assert!(matches!(spoof_patch, Err(FfiError::Auth { .. })));

    let search_exfil = ws
        .search(
            "FfiExfilSecretToken777".to_string(),
            None,
            Some(folder_a.id.clone()),
            20,
            0,
        )
        .expect("search folder a");
    assert!(search_exfil.is_empty());

    let listed_a = ws
        .list_items(FfiItemFilter {
            folder_id: Some(folder_a.id.clone()),
            kind: None,
            pinned_only: false,
            archived: None,
            include_deleted: false,
            limit: 50,
            offset: 0,
        })
        .expect("list folder a");
    for item in &listed_a {
        assert_ne!(item.title, "SecretBTitle");
        assert_ne!(
            item.content_inline.as_deref(),
            Some("FfiExfilSecretToken777")
        );
        if item.id == "ffi-a-spoof" || item.id == "ffi-a-missing" {
            assert!(item.decryption_locked);
            assert_eq!(item.title, ENCRYPTED_TITLE_PLACEHOLDER);
            assert_eq!(item.content_inline, None);
        }
    }

    let snap = ws.cold_start_snapshot(25).expect("cold start snapshot");
    for item in &snap.recent_items {
        if item.id == "ffi-a-spoof" || item.id == "ffi-a-missing" {
            assert!(item.decryption_locked);
            assert_eq!(item.title, ENCRYPTED_TITLE_PLACEHOLDER);
            assert_eq!(item.content_inline, None);
        }
    }
}

#[test]
fn ffi_register_local_blob_and_create_item_with_blob_persists_ref_and_outbox() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("blob-ffi.db").to_string_lossy().to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    ws.setup_vault("blob-vault-pass".to_string())
        .expect("setup vault");
    let vault_folder = ws
        .create_folder("Vault".to_string(), None, true)
        .expect("vault folder");

    let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
    let sha = ws
        .register_local_blob("image/png".to_string(), png_bytes.clone(), true)
        .expect("register local blob");
    assert_eq!(sha.len(), 64);
    assert_eq!(
        ws.get_cached_blob(sha.clone()).expect("get cached blob"),
        Some(png_bytes.clone())
    );

    let created = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("ffi-blob-item-1".to_string()),
                kind: FfiItemKind::Image,
                title: "Diagram".to_string(),
                content_inline: Some("{\"filename\":\"diagram.png\"}".to_string()),
                folder_id: None,
                tag_names: vec!["media".to_string()],
                pinned: false,
                encrypt: false,
            },
            Some(sha.clone()),
            Some("image/png".to_string()),
            "share_extension".to_string(),
        )
        .expect("create item with blob");

    assert_eq!(created.item.blob_sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(created.item.mime_type, "image/png");

    let fetched = ws
        .get_item("ffi-blob-item-1".to_string())
        .expect("get item")
        .expect("exists");
    assert_eq!(fetched.item.blob_sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(fetched.item.mime_type, "image/png");

    let encrypt_flag_err = ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("ffi-blob-err-1".to_string()),
            kind: FfiItemKind::Image,
            title: "Encrypted Flag Reject".to_string(),
            content_inline: None,
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: true,
        },
        Some(sha.clone()),
        Some("image/png".to_string()),
        "share_extension".to_string(),
    );
    assert!(matches!(
        encrypt_flag_err,
        Err(FfiError::InvalidInput { .. })
    ));

    let vault_folder_err = ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("ffi-blob-err-2".to_string()),
            kind: FfiItemKind::File,
            title: "Vault Folder Reject".to_string(),
            content_inline: None,
            folder_id: Some(vault_folder.id),
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        Some(sha.clone()),
        Some("application/pdf".to_string()),
        "share_extension".to_string(),
    );
    assert!(matches!(
        vault_folder_err,
        Err(FfiError::InvalidInput { .. })
    ));
    drop(ws);

    let storage = Storage::open(&db_path).expect("open storage");
    let blob_meta = storage
        .get_blob_meta(&sha)
        .expect("get blob meta")
        .expect("blob meta exists");
    assert_eq!(blob_meta.mime_type, "image/png");
    assert_eq!(blob_meta.byte_size, png_bytes.len() as u64);

    let outbox = storage
        .peek_outbox(50, i64::MAX)
        .expect("peek outbox")
        .into_iter()
        .filter(|m| m.entity_id.as_deref() == Some("ffi-blob-item-1"))
        .collect::<Vec<_>>();
    let item_mutation = outbox.last().expect("item outbox mutation");
    let data = item_mutation.data.as_ref().expect("outbox data");
    assert_eq!(data["blob_sha256"], sha);
    assert_eq!(data["mime_type"], "image/png");
}

#[test]
fn ffi_import_vault_params_locks_stale_vmk_and_guards_existing_e2ee_items() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open in memory");

    let local_setup = ws
        .setup_vault("local-pass-123".to_string())
        .expect("local setup");
    assert!(ws.is_vault_unlocked());

    let server_bundle =
        setup_vault_credentials("server-pass-456", KdfParams::interactive()).expect("server creds");
    ws.import_vault_params(
        server_bundle.vault_kdf_salt.clone(),
        server_bundle.vault_key_check.clone(),
    )
    .expect("import server params without e2ee items");
    assert!(!ws.is_vault_unlocked());
    assert!(
        !ws.unlock_vault("local-pass-123".to_string())
            .expect("old pass rejected")
    );
    assert!(
        ws.unlock_vault("server-pass-456".to_string())
            .expect("server pass accepted")
    );

    let _ = ws
        .create_item(
            FfiItemCreate {
                id: Some("e2ee-guard-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Guarded".to_string(),
                content_inline: Some("Body".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create encrypted item");

    let conflict = ws.import_vault_params(local_setup.vault_kdf_salt, local_setup.vault_key_check);
    assert!(matches!(conflict, Err(FfiError::Conflict { .. })));
}

#[test]
fn ffi_vault_recovery_unlock_and_rotation_rekeys_persisted_items_and_revisions() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("vault-rotate.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let initial_setup = {
        let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
            .expect("open workspace");
        let setup = ws
            .setup_vault("initial-pass-123".to_string())
            .expect("setup vault");
        let created = ws
            .create_item(
                FfiItemCreate {
                    id: Some("e2ee-rotate-1".to_string()),
                    kind: FfiItemKind::Markdown,
                    title: "Initial Vault Title".to_string(),
                    content_inline: Some("Initial Secret Body".to_string()),
                    folder_id: None,
                    tag_names: vec!["vault".to_string()],
                    pinned: false,
                    encrypt: true,
                },
                "windows".to_string(),
            )
            .expect("create e2ee item");
        ws.patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: Some("Updated Vault Title".to_string()),
                content_inline: Some("Updated Secret Body".to_string()),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: created.item.revision,
            },
            "windows".to_string(),
        )
        .expect("patch e2ee item");

        ws.lock_vault();
        assert!(!ws.is_vault_unlocked());

        assert!(
            ws.unlock_vault_with_recovery_key("abandon ability".to_string())
                .is_err()
        );
        let wrong_rk = typica_crypto::RecoveryKey::generate()
            .expect("rk")
            .to_base32_grouped();
        assert!(
            !ws.unlock_vault_with_recovery_key(wrong_rk)
                .expect("wrong rk returns false")
        );
        assert!(
            ws.unlock_vault_with_recovery_key(setup.recovery_key_base32.clone())
                .expect("unlock with base32 recovery key")
        );
        assert!(ws.is_vault_unlocked());

        let rotated = ws
            .recover_vault_with_recovery_key(
                setup.recovery_key_mnemonic.clone(),
                "rotated-pass-456".to_string(),
            )
            .expect("rotate vault credentials");
        assert_ne!(rotated.recovery_key_base32, setup.recovery_key_base32);
        assert!(ws.is_vault_unlocked());
        (setup, rotated)
    };

    let (old_setup, new_setup) = initial_setup;
    let storage = Storage::open(&db_path).expect("open storage");
    assert_eq!(
        storage
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .as_deref(),
        Some(new_setup.vault_kdf_salt.as_str())
    );
    assert_eq!(
        storage
            .get_sync_state("vault_key_check")
            .expect("check")
            .as_deref(),
        Some(new_setup.vault_key_check.as_str())
    );
    assert!(
        storage
            .get_sync_state("vault_wrapped_vmk_by_recovery")
            .expect("wrapped")
            .is_some()
    );
    drop(storage);

    let reopened = TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("reopen");
    assert!(
        !reopened
            .unlock_vault("initial-pass-123".to_string())
            .expect("old pass check")
    );
    assert!(
        !reopened
            .unlock_vault_with_recovery_key(old_setup.recovery_key_mnemonic)
            .expect("old rk check")
    );
    assert!(
        reopened
            .unlock_vault("rotated-pass-456".to_string())
            .expect("new pass check")
    );

    let detail = reopened
        .get_item("e2ee-rotate-1".to_string())
        .expect("get item")
        .expect("item exists");
    assert_eq!(detail.item.title, "Updated Vault Title");
    assert_eq!(
        detail.item.content_inline.as_deref(),
        Some("Updated Secret Body")
    );

    let restored = reopened
        .restore_item_revision("e2ee-rotate-1".to_string(), 1, "windows".to_string())
        .expect("restore rotated revision 1");
    assert_eq!(restored.item.title, "Initial Vault Title");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Initial Secret Body")
    );

    reopened.lock_vault();
    assert!(
        reopened
            .unlock_vault_with_recovery_key(new_setup.recovery_key_mnemonic)
            .expect("new rk unlock")
    );
    let hits = reopened
        .search("Initial Secret Body".to_string(), None, None, 10, 0)
        .expect("search rekeyed item");
    assert_eq!(hits.len(), 1);
}

#[test]
fn ffi_derive_vault_draft_key_matches_across_passphrase_and_recovery_unlock() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("vault-draft-key.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws = TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    assert!(matches!(
        ws.derive_vault_draft_key(),
        Err(FfiError::VaultLocked { .. })
    ));

    let setup = ws
        .setup_vault("draft-key-pass-123".to_string())
        .expect("setup vault");
    let setup_key = ws.derive_vault_draft_key().expect("derive key after setup");
    assert_eq!(setup_key.len(), 32);

    ws.lock_vault();
    assert!(matches!(
        ws.derive_vault_draft_key(),
        Err(FfiError::VaultLocked { .. })
    ));

    assert!(
        ws.unlock_vault("draft-key-pass-123".to_string())
            .expect("unlock with passphrase")
    );
    let pass_key = ws
        .derive_vault_draft_key()
        .expect("derive key after passphrase unlock");
    assert_eq!(pass_key, setup_key);

    ws.lock_vault();
    assert!(
        ws.unlock_vault_with_recovery_key(setup.recovery_key_mnemonic.clone())
            .expect("unlock with mnemonic recovery key")
    );
    let mnemonic_key = ws
        .derive_vault_draft_key()
        .expect("derive key after mnemonic recovery unlock");
    assert_eq!(mnemonic_key, setup_key);

    ws.lock_vault();
    assert!(
        ws.unlock_vault_with_recovery_key(setup.recovery_key_base32)
            .expect("unlock with base32 recovery key")
    );
    let base32_key = ws
        .derive_vault_draft_key()
        .expect("derive key after base32 recovery unlock");
    assert_eq!(base32_key, setup_key);
}

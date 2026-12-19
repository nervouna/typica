use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use camino::Utf8PathBuf;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use typica_crypto::{
    KdfParams, encrypt_inline_item, encrypt_item_blob, setup_vault_credentials, unwrap_dek,
};
use typica_ffi::{
    FfiAiGlobalPolicy, FfiAiIndexStatus, FfiCommandInvocation, FfiCommandTarget, FfiConfigEntry,
    FfiEncryptionMode, FfiError, FfiExportFormat, FfiExportedItem, FfiFolderAiPolicy,
    FfiFolderPatch, FfiItemCreate, FfiItemFilter, FfiItemKind, FfiItemPatch, FfiKeyModifiers,
    FfiKeymapEngine, FfiKeymapMode, FfiLinkType, FfiMarkdownDocument, FfiRemoteSearchMode,
    FfiSyncConfig, FfiTextObjectKind, FfiTextObjectScope, FfiThemeAppearance,
    FfiVaultRotationResult, FfiVimMode, FfiVimMotion, FfiVimOperator, FfiVimTextObject,
    FfiWatchReport, TypicaWorkspace, apply_json_patch_json, builtin_theme_presets,
    evaluate_jsonpath_json, extract_links, format_json, list_keymap_commands,
    list_sensitive_remote_keymap_commands, query_jsonl_text, query_jsonl_viewport_from_file,
    query_xml_nodes, resolve_custom_theme_json, resolve_theme, sniff_jsonl_schema_from_file,
    validate_json, validate_keymap_overrides_json, validate_remote_keymap_overrides_json,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemCreate, ItemKind,
};
use typica_storage::{BlobCache, LocalSearchQuery, Storage};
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
    assert!(swift_src.contains("struct FfiWatchReport"));
    assert!(swift_src.contains("class FfiMarkdownDocument"));
    assert!(swift_src.contains("struct FfiConfigEntry"));
    assert!(swift_src.contains("struct FfiAiGlobalPolicy"));
    assert!(swift_src.contains("struct FfiVaultRotationResult"));
    assert!(swift_src.contains("func recoverVaultWithRemoteSync("));
    assert!(swift_src.contains("func getRemoteConfig"));
    assert!(swift_src.contains("func putRemoteConfig"));
    assert!(swift_src.contains("func getAiGlobalEnabled"));
    assert!(swift_src.contains("func setAiGlobalEnabled"));
    assert!(swift_src.contains("func getCachedConfig"));
    assert!(swift_src.contains("func getCachedAiGlobalEnabled"));
    assert!(swift_src.contains("builtinThemePresets"));
    assert!(swift_src.contains("func uploadBlob("));
    assert!(swift_src.contains("func fetchBlob("));
    assert!(swift_src.contains("func uploadBlobThumbnail("));
    assert!(swift_src.contains("func fetchBlobThumbnail("));
    assert!(swift_src.contains("func watchSyncOnce("));
    assert!(swift_src.contains("enum FfiFolderAiPolicy"));
    assert!(swift_src.contains("struct FfiFolderPatch"));
    assert!(swift_src.contains("func updateFolder("));
    assert!(swift_src.contains("enum FfiExportFormat"));
    assert!(swift_src.contains("struct FfiExportedItem"));
    assert!(swift_src.contains("func exportItem("));
    assert!(swift_src.contains("func deleteTag("));
    assert!(swift_src.contains("func validateKeymapOverridesJson("));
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

fn mock_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn mock_sha1_digest(input: &[u8]) -> [u8; 20] {
    let mut data = input.to_vec();
    let bit_len = (data.len() as u64) * 8;
    data.push(0x80);
    while (data.len() % 64) != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for chunk in data.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (idx, word) in h.iter().enumerate() {
        out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn mock_base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn mock_ws_accept(key: &str) -> String {
    let mut combined = key.trim().as_bytes().to_vec();
    combined.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    mock_base64_encode(&mock_sha1_digest(&combined))
}

fn mock_ws_encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | (opcode & 0x0F));
    if payload.len() < 126 {
        frame.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    frame
}

async fn mock_ws_read_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.ok()?;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len7 = hdr[1] & 0x7F;
    let len = match len7 {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.ok()?;
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.ok()?;
            u64::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).await.ok()?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.ok()?;
    if let Some(m) = mask {
        for (idx, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[idx % 4];
        }
    }
    Some((opcode, payload))
}

#[derive(Clone)]
struct FfiMockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl FfiMockResponse {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(value).unwrap(),
        }
    }

    fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body,
        }
    }
}

#[derive(Clone)]
struct FfiMockMultipart {
    sha256: String,
    mime_type: String,
    expected_byte_size: u64,
    parts: HashMap<u32, (String, Vec<u8>)>,
}

struct FfiMockState {
    expected_token: String,
    seq: u64,
    sync_log: Vec<Value>,
    items: HashMap<String, Value>,
    folders: HashMap<String, Value>,
    tags: HashMap<String, Value>,
    blobs: HashMap<String, (Vec<u8>, String)>,
    staged_r2: HashMap<String, (Vec<u8>, String)>,
    thumbs: HashMap<String, (Vec<u8>, String, String)>,
    multipart_uploads: HashMap<String, FfiMockMultipart>,
    multipart_seq: usize,
    requests: Vec<(String, String)>,
    ws_connections: usize,
    drop_next_ws: bool,
    delta_page_limit: Option<usize>,
    fail_delta_since_seq: Option<u64>,
    remote_graph: Option<Value>,
    remote_search_results: Vec<Value>,
    ai_statuses: HashMap<String, Value>,
    last_search_body: Option<Value>,
    configs: HashMap<String, Value>,
    folder_scoped_token: Option<String>,
    vault_params: Option<Value>,
    revisions: HashMap<String, Vec<Value>>,
    queued_push_responses: VecDeque<FfiMockResponse>,
    last_vault_setup_body: Option<Value>,
    pushed_mutations: Vec<Value>,
}

impl FfiMockState {
    fn new(expected_token: &str) -> Self {
        Self {
            expected_token: expected_token.to_owned(),
            seq: 0,
            sync_log: Vec::new(),
            items: HashMap::new(),
            folders: HashMap::new(),
            tags: HashMap::new(),
            blobs: HashMap::new(),
            staged_r2: HashMap::new(),
            thumbs: HashMap::new(),
            multipart_uploads: HashMap::new(),
            multipart_seq: 0,
            requests: Vec::new(),
            ws_connections: 0,
            drop_next_ws: false,
            delta_page_limit: None,
            fail_delta_since_seq: None,
            remote_graph: None,
            remote_search_results: Vec::new(),
            ai_statuses: HashMap::new(),
            last_search_body: None,
            configs: HashMap::new(),
            folder_scoped_token: None,
            vault_params: None,
            revisions: HashMap::new(),
            queued_push_responses: VecDeque::new(),
            last_vault_setup_body: None,
            pushed_mutations: Vec::new(),
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

struct FfiWsMessage(String);

struct FfiMockServer {
    base_url: String,
    state: Arc<Mutex<FfiMockState>>,
    ws_tx: broadcast::Sender<FfiWsMessage>,
    runtime: tokio::runtime::Runtime,
    task: tokio::task::JoinHandle<()>,
}

impl FfiMockServer {
    fn start(expected_token: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        let state = Arc::new(Mutex::new(FfiMockState::new(expected_token)));
        let (ws_tx, _) = broadcast::channel(64);
        let (tx, rx) = std::sync::mpsc::channel();
        let state_srv = Arc::clone(&state);
        let ws_tx_srv = ws_tx.clone();
        let task = runtime.spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send addr");
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&state_srv);
                let ws_tx = ws_tx_srv.clone();
                tokio::spawn(async move {
                    ffi_mock_handle_conn(stream, state, ws_tx).await;
                });
            }
        });
        let base_url = rx.recv().expect("recv addr");
        Self {
            base_url,
            state,
            ws_tx,
            runtime,
            task,
        }
    }

    fn shutdown(self) {
        self.task.abort();
        drop(self.runtime);
    }
}

async fn ffi_mock_read_head(stream: &mut TcpStream) -> Option<(Vec<u8>, usize)> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return Some((buf, pos + 4));
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
}

fn ffi_mock_parse_head(
    head_bytes: &[u8],
) -> Option<(String, String, String, HashMap<String, String>)> {
    let text = std::str::from_utf8(head_bytes).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (target, String::new()),
    };
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    Some((method, path, query, headers))
}

impl FfiWsMessage {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl Clone for FfiWsMessage {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

async fn ffi_mock_handle_conn(
    mut stream: TcpStream,
    state: Arc<Mutex<FfiMockState>>,
    ws_tx: broadcast::Sender<FfiWsMessage>,
) {
    let Some((raw, head_end)) = ffi_mock_read_head(&mut stream).await else {
        return;
    };
    let Some((method, path, query, headers)) = ffi_mock_parse_head(&raw[..head_end]) else {
        return;
    };

    let is_ws = method == "GET"
        && path == "/v1/sync/ws"
        && headers
            .get("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        let expected_auth = format!("Bearer {}", state.lock().unwrap().expected_token);
        if headers.get("authorization") != Some(&expected_auth) {
            let _ = stream
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return;
        }
        let Some(ws_key) = headers.get("sec-websocket-key") else {
            return;
        };
        let accept = mock_ws_accept(ws_key);
        let handshake = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if stream.write_all(handshake.as_bytes()).await.is_err() {
            return;
        }
        let should_drop = {
            let mut g = state.lock().unwrap();
            g.ws_connections += 1;
            let drop_flag = g.drop_next_ws;
            g.drop_next_ws = false;
            drop_flag
        };
        if should_drop {
            return;
        }
        let mut ws_rx = ws_tx.subscribe();
        loop {
            tokio::select! {
                incoming = mock_ws_read_frame(&mut stream) => {
                    match incoming {
                        Some((0x1, payload)) => {
                            let txt = String::from_utf8_lossy(&payload);
                            if txt.contains("\"ping\"") {
                                let last_seq = state.lock().unwrap().seq;
                                let pong = json!({ "type": "pong", "last_seq": last_seq }).to_string();
                                let frame = mock_ws_encode_frame(0x1, pong.as_bytes());
                                if stream.write_all(&frame).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Some((0x9, payload)) => {
                            let frame = mock_ws_encode_frame(0xA, &payload);
                            if stream.write_all(&frame).await.is_err() {
                                break;
                            }
                        }
                        Some((0x8, _)) | None => break,
                        _ => {}
                    }
                }
                ctrl = ws_rx.recv() => {
                    match ctrl {
                        Ok(msg) => {
                            let frame = mock_ws_encode_frame(0x1, msg.as_str().as_bytes());
                            if stream.write_all(&frame).await.is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
        return;
    }

    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[head_end..].to_vec();
    let mut read_buf = vec![0u8; 64 * 1024];
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let max_read = remaining.min(read_buf.len());
        let Ok(n) = stream.read(&mut read_buf[..max_read]).await else {
            return;
        };
        if n == 0 {
            return;
        }
        body.extend_from_slice(&read_buf[..n]);
    }
    body.truncate(content_length);

    let resp = ffi_mock_dispatch(&state, &method, &path, &query, &headers, &body);
    let reason = match resp.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        reason,
        resp.body.len()
    );
    for (k, v) in resp.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&resp.body).await;
    let _ = stream.flush().await;
}

fn ffi_mock_dispatch(
    state: &Arc<Mutex<FfiMockState>>,
    method: &str,
    path: &str,
    query: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> FfiMockResponse {
    let mut g = state.lock().unwrap();
    g.requests.push((method.to_owned(), path.to_owned()));
    let expected_auth = format!("Bearer {}", g.expected_token);
    let scoped_auth = g
        .folder_scoped_token
        .as_ref()
        .map(|tok| format!("Bearer {tok}"));
    let auth_header = headers.get("authorization");
    let is_folder_scoped = scoped_auth.as_ref().is_some_and(|s| auth_header == Some(s));
    if auth_header != Some(&expected_auth) && !is_folder_scoped {
        return FfiMockResponse::json(401, &json!({ "error": "Unauthorized" }));
    }

    match (method, path) {
        ("GET", "/v1/sync/delta") => {
            let since_seq = query
                .split('&')
                .find_map(|p| p.strip_prefix("since_seq="))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if g.fail_delta_since_seq == Some(since_seq) {
                return FfiMockResponse::json(500, &json!({ "error": "Injected delta failure" }));
            }
            let mut entries = Vec::new();
            let mut items = Vec::new();
            let mut tags = Vec::new();
            let mut seen_items = HashSet::new();
            let mut seen_tags = HashSet::new();
            let mut has_more = false;
            let mut page_latest_seq = g.seq;
            for entry in &g.sync_log {
                let seq = entry["seq"].as_u64().unwrap_or(0);
                if seq <= since_seq {
                    continue;
                }
                if g.delta_page_limit
                    .is_some_and(|limit| entries.len() >= limit)
                {
                    has_more = true;
                    break;
                }
                page_latest_seq = seq;
                entries.push(entry.clone());
                let etype = entry["entity_type"].as_str().unwrap_or("");
                let eid = entry["entity_id"].as_str().unwrap_or("").to_owned();
                if etype == "item"
                    && seen_items.insert(eid.clone())
                    && let Some(item) = g.items.get(&eid)
                {
                    items.push(item.clone());
                } else if etype == "tag"
                    && seen_tags.insert(eid.clone())
                    && let Some(tag) = g.tags.get(&eid)
                {
                    tags.push(tag.clone());
                }
            }
            if !has_more {
                page_latest_seq = g.seq;
            }
            FfiMockResponse::json(
                200,
                &json!({
                    "since_seq": since_seq,
                    "latest_seq": page_latest_seq,
                    "has_more": has_more,
                    "entries": entries,
                    "entities": {
                        "items": items,
                        "folders": [],
                        "tags": tags,
                        "config": []
                    }
                }),
            )
        }
        ("POST", "/v1/sync/push") => {
            if let Some(override_resp) = g.queued_push_responses.pop_front() {
                return override_resp;
            }
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            let muts = parsed["mutations"].as_array().cloned().unwrap_or_default();
            let mut results = Vec::new();
            let mut conflicts = Vec::new();
            for m in muts {
                let cid = m["client_mutation_id"].as_str().unwrap_or("").to_owned();
                let etype = m["entity_type"].as_str().unwrap_or("item").to_owned();
                let eid = m["entity_id"].as_str().unwrap_or("").to_owned();
                let op = m["op"].as_str().unwrap_or("upsert").to_owned();
                let data = &m["data"];
                g.pushed_mutations.push(m.clone());
                if etype == "item" && op == "upsert" {
                    if let Some(sha) = data["blob_sha256"].as_str()
                        && !g.blobs.contains_key(sha)
                    {
                        return FfiMockResponse::json(
                            404,
                            &json!({ "error": "Referenced blob not found" }),
                        );
                    }
                    if let Some(existing) = g.items.get(&eid).cloned() {
                        let cur_rev = existing["revision"].as_u64().unwrap_or(1);
                        let base_rev = m["base_revision"].as_u64().unwrap_or(0);
                        if base_rev != cur_rev {
                            let conflict_id = format!("{eid}-conflict-{}", g.seq + 1);
                            let mut conflict_item = existing.clone();
                            conflict_item["id"] = json!(conflict_id);
                            conflict_item["revision"] = json!(1);
                            g.items.insert(conflict_id.clone(), conflict_item.clone());
                            let seq = g.next_seq();
                            g.sync_log.push(json!({
                                "seq": seq,
                                "entity_type": "item",
                                "entity_id": conflict_id,
                                "op": "upsert",
                                "payload": null,
                                "created_at": 1_000
                            }));
                            let res = json!({
                                "client_mutation_id": cid,
                                "status": "conflict",
                                "replayed": false,
                                "entity_type": "item",
                                "entity_id": eid,
                                "op": "upsert",
                                "seq": seq,
                                "base_revision": base_rev,
                                "current_revision": cur_rev,
                                "conflict_item_id": conflict_id,
                                "conflict_item": conflict_item,
                                "current_item": existing,
                                "conflict": {
                                    "reason": "revision_mismatch",
                                    "base_revision": base_rev,
                                    "current_revision": cur_rev,
                                    "conflict_item_id": conflict_id,
                                    "conflict_item": conflict_item,
                                    "current_item": existing
                                }
                            });
                            conflicts.push(res.clone());
                            results.push(res);
                            continue;
                        }
                    }
                    let seq = g.next_seq();
                    let next_rev = g
                        .items
                        .get(&eid)
                        .and_then(|it| it["revision"].as_u64())
                        .map_or(1, |r| r + 1);
                    let kind = data["kind"].as_str().unwrap_or("markdown");
                    let title = data["title"].as_str().unwrap_or("");
                    let mime_type = data["mime_type"]
                        .as_str()
                        .unwrap_or("application/octet-stream");
                    let byte_size = data["blob_sha256"]
                        .as_str()
                        .and_then(|s| g.blobs.get(s))
                        .map_or(0, |(b, _)| b.len() as u64);
                    let ai_status = data
                        .get("ai_index_status")
                        .and_then(Value::as_str)
                        .unwrap_or("pending");
                    let item = json!({
                        "id": eid,
                        "kind": kind,
                        "mime_type": mime_type,
                        "title": title,
                        "content_inline": data["content_inline"],
                        "blob_sha256": data["blob_sha256"],
                        "folder_id": data["folder_id"],
                        "encryption_mode": data.get("encryption_mode").and_then(Value::as_str).unwrap_or("none"),
                        "encryption_meta": data["encryption_meta"],
                        "ai_index_status": ai_status,
                        "byte_size": byte_size,
                        "metadata": {},
                        "pinned": false,
                        "revision": next_rev,
                        "created_at": 1_000,
                        "updated_at": 1_000,
                        "deleted_at": null,
                        "tags": [],
                        "backlinks": [],
                        "outgoing_links": []
                    });
                    g.items.insert(eid.clone(), item.clone());
                    g.revisions.entry(eid.clone()).or_default().push(json!({
                        "id": format!("rev-{eid}-{next_rev}"),
                        "item_id": eid,
                        "revision": next_rev,
                        "kind": kind,
                        "mime_type": mime_type,
                        "title": title,
                        "content_inline": data["content_inline"],
                        "blob_sha256": data["blob_sha256"],
                        "metadata": {},
                        "encryption_mode": data.get("encryption_mode").and_then(Value::as_str).unwrap_or("none"),
                        "encryption_meta": data["encryption_meta"],
                        "actor": "sync",
                        "created_at": 1_000
                    }));
                    g.sync_log.push(json!({
                        "seq": seq,
                        "entity_type": "item",
                        "entity_id": eid,
                        "op": "upsert",
                        "payload": null,
                        "created_at": 1_000
                    }));
                    results.push(json!({
                        "client_mutation_id": cid,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "item",
                        "entity_id": eid,
                        "op": "upsert",
                        "seq": seq,
                        "revision": next_rev,
                        "item": item
                    }));
                } else if etype == "folder" && op == "upsert" {
                    let seq = g.next_seq();
                    let folder = json!({
                        "id": eid,
                        "parent_id": data["parent_id"],
                        "name": data["name"],
                        "icon": data["icon"],
                        "sort_order": data["sort_order"].as_i64().unwrap_or(0),
                        "is_vault": data["is_vault"].as_bool().unwrap_or(false),
                        "ai_index_policy": data.get("ai_index_policy").and_then(Value::as_str).unwrap_or("inherit"),
                        "created_at": data.get("created_at").and_then(Value::as_i64).unwrap_or(1_000),
                        "updated_at": data.get("updated_at").and_then(Value::as_i64).unwrap_or(1_000),
                        "deleted_at": data["deleted_at"]
                    });
                    g.folders.insert(eid.clone(), folder.clone());
                    results.push(json!({
                        "client_mutation_id": cid,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "folder",
                        "entity_id": eid,
                        "op": "upsert",
                        "seq": seq,
                        "folder": folder
                    }));
                } else if etype == "tag" && op == "delete" {
                    let seq = g.next_seq();
                    let permanent = m["permanent"].as_bool().unwrap_or(false);
                    if permanent {
                        g.tags.remove(&eid);
                    } else if let Some(existing_tag) = g.tags.get_mut(&eid) {
                        existing_tag["deleted_at"] = json!(9_999);
                    }
                    results.push(json!({
                        "client_mutation_id": cid,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "tag",
                        "entity_id": eid,
                        "op": "delete",
                        "seq": seq,
                        "permanent": permanent,
                        "deleted_at": 9_999
                    }));
                } else {
                    let seq = g.next_seq();
                    if etype == "tag" && op == "upsert" {
                        g.tags.insert(eid.clone(), data.clone());
                    }
                    results.push(json!({
                        "client_mutation_id": cid,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": etype,
                        "entity_id": eid,
                        "op": op,
                        "seq": seq
                    }));
                }
            }
            FfiMockResponse::json(
                200,
                &json!({
                    "results": results,
                    "conflicts": conflicts,
                    "latest_seq": g.seq
                }),
            )
        }
        ("POST", "/v1/blobs/presign") => {
            let parsed: Value = serde_json::from_slice(body).unwrap();
            let sha = parsed["sha256"].as_str().unwrap().to_owned();
            let mime = parsed["mime_type"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_owned();
            let byte_size = parsed["byte_size"].as_u64().unwrap_or(0);
            let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
            if let Some((bytes, stored_mime)) = g.blobs.get(&sha) {
                return FfiMockResponse::json(
                    200,
                    &json!({
                        "exists": true,
                        "deduplicated": true,
                        "sha256": sha,
                        "r2_key": r2_key,
                        "commit_url": "/v1/blobs/commit",
                        "blob": {
                            "sha256": sha,
                            "r2_key": r2_key,
                            "mime_type": stored_mime,
                            "byte_size": bytes.len(),
                            "is_encrypted": false,
                            "thumb_r2_key": Value::Null,
                            "created_at": 1_000
                        }
                    }),
                );
            }
            if byte_size > 20 * 1024 * 1024 {
                return FfiMockResponse::json(
                    200,
                    &json!({
                        "exists": false,
                        "deduplicated": false,
                        "sha256": sha,
                        "r2_key": r2_key,
                        "mime_type": mime,
                        "byte_size": byte_size,
                        "upload_method": "MULTIPART",
                        "upload_url": Value::Null,
                        "commit_url": "/v1/blobs/commit",
                        "multipart": {
                            "create_url": "/v1/blobs/multipart/create",
                            "part_size_bytes": 5 * 1024 * 1024,
                            "threshold_bytes": 20 * 1024 * 1024
                        }
                    }),
                );
            }
            FfiMockResponse::json(
                200,
                &json!({
                    "exists": false,
                    "deduplicated": false,
                    "sha256": sha,
                    "r2_key": r2_key,
                    "mime_type": mime,
                    "byte_size": byte_size,
                    "upload_method": "PUT",
                    "upload_url": format!("/v1/blobs/upload/{sha}"),
                    "commit_url": "/v1/blobs/commit"
                }),
            )
        }
        ("POST", "/v1/blobs/multipart/create") => {
            let parsed: Value = serde_json::from_slice(body).unwrap();
            let sha = parsed["sha256"].as_str().unwrap().to_owned();
            let mime = parsed["mime_type"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_owned();
            let byte_size = parsed["byte_size"].as_u64().unwrap_or(0);
            g.multipart_seq += 1;
            let upload_id = format!("mp-{}", g.multipart_seq);
            let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
            g.multipart_uploads.insert(
                upload_id.clone(),
                FfiMockMultipart {
                    sha256: sha.clone(),
                    mime_type: mime,
                    expected_byte_size: byte_size,
                    parts: HashMap::new(),
                },
            );
            FfiMockResponse::json(
                201,
                &json!({
                    "deduplicated": false,
                    "exists": false,
                    "upload_id": upload_id,
                    "key": r2_key,
                    "r2_key": r2_key,
                    "sha256": sha
                }),
            )
        }
        ("PUT", p) if p.starts_with("/v1/blobs/multipart/") && p.contains("/part/") => {
            let rest = p.trim_start_matches("/v1/blobs/multipart/");
            let (upload_id, raw_part) = rest.rsplit_once("/part/").unwrap();
            let part_number = raw_part.parse::<u32>().unwrap();
            let etag = format!("etag-{part_number}-{}", mock_sha256_hex(body));
            let upload = g.multipart_uploads.get_mut(upload_id).unwrap();
            upload
                .parts
                .insert(part_number, (etag.clone(), body.to_vec()));
            FfiMockResponse::json(200, &json!({ "part_number": part_number, "etag": etag }))
        }
        ("POST", p) if p.starts_with("/v1/blobs/multipart/") && p.ends_with("/complete") => {
            let rest = p.trim_start_matches("/v1/blobs/multipart/");
            let upload_id = rest.trim_end_matches("/complete");
            let parsed: Value = serde_json::from_slice(body).unwrap();
            let sha = parsed["sha256"].as_str().unwrap().to_owned();
            let upload = g.multipart_uploads.remove(upload_id).unwrap();
            assert_eq!(upload.sha256, sha);
            let mut parts: Vec<u32> = upload.parts.keys().copied().collect();
            parts.sort();
            let mut assembled = Vec::new();
            for num in parts {
                assembled.extend_from_slice(&upload.parts[&num].1);
            }
            assert_eq!(assembled.len() as u64, upload.expected_byte_size);
            assert_eq!(mock_sha256_hex(&assembled), sha);
            let byte_size = assembled.len() as u64;
            g.staged_r2
                .insert(sha.clone(), (assembled, upload.mime_type.clone()));
            let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
            FfiMockResponse::json(
                200,
                &json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "byte_size": byte_size,
                    "mime_type": upload.mime_type
                }),
            )
        }
        ("PUT", p) if p.starts_with("/v1/blobs/upload/") => {
            let sha = p.trim_start_matches("/v1/blobs/upload/");
            assert_eq!(mock_sha256_hex(body), sha);
            let mime = headers
                .get("content-type")
                .cloned()
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
            g.staged_r2
                .insert(sha.to_owned(), (body.to_vec(), mime.clone()));
            FfiMockResponse::json(
                201,
                &json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "byte_size": body.len(),
                    "mime_type": mime,
                    "deduplicated": false
                }),
            )
        }
        ("POST", "/v1/blobs/commit") => {
            let parsed: Value = serde_json::from_slice(body).unwrap();
            let sha = parsed["sha256"].as_str().unwrap().to_owned();
            let mime = parsed["mime_type"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_owned();
            let is_encrypted = parsed["is_encrypted"].as_bool().unwrap_or(false);
            let thumb_r2_key = parsed
                .get("thumb_r2_key")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let (staged_bytes, _) = g.staged_r2.get(&sha).unwrap().clone();
            let len = staged_bytes.len();
            g.blobs.insert(sha.clone(), (staged_bytes, mime.clone()));
            let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
            FfiMockResponse::json(
                201,
                &json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "mime_type": mime,
                    "byte_size": len,
                    "is_encrypted": is_encrypted,
                    "thumb_r2_key": thumb_r2_key,
                    "created_at": 1_000,
                    "deduplicated": false
                }),
            )
        }
        ("PUT", p) if p.starts_with("/v1/blobs/thumb/") => {
            let sha = p.trim_start_matches("/v1/blobs/thumb/");
            let mime = headers
                .get("content-type")
                .cloned()
                .unwrap_or_else(|| "image/webp".to_owned());
            let r2_key = format!("thumbs/{}/{}/{sha}.webp", &sha[0..2], &sha[2..4]);
            let etag = format!("\"thumb-{}\"", mock_sha256_hex(body));
            let existed = g.thumbs.contains_key(sha);
            g.thumbs
                .insert(sha.to_owned(), (body.to_vec(), mime.clone(), etag.clone()));
            FfiMockResponse::json(
                if existed { 200 } else { 201 },
                &json!({
                    "sha256": sha,
                    "thumb_r2_key": r2_key,
                    "byte_size": body.len(),
                    "mime_type": mime,
                    "etag": etag
                }),
            )
        }
        ("GET", p) if p.starts_with("/v1/blobs/") && p.ends_with("/thumb") => {
            let sha = p
                .trim_start_matches("/v1/blobs/")
                .trim_end_matches("/thumb");
            let Some((bytes, mime, etag)) = g.thumbs.get(sha) else {
                return FfiMockResponse::json(404, &json!({ "error": "Thumbnail not found" }));
            };
            let mut resp = FfiMockResponse::bytes(200, mime, bytes.clone());
            resp.headers.push(("ETag".to_owned(), etag.clone()));
            resp
        }
        ("GET", p) if p.starts_with("/v1/blobs/") => {
            let sha = p.trim_start_matches("/v1/blobs/");
            let Some((bytes, mime)) = g.blobs.get(sha) else {
                return FfiMockResponse::json(404, &json!({ "error": "Blob not found" }));
            };
            FfiMockResponse::bytes(200, mime, bytes.clone())
        }
        ("GET", "/v1/graph") => {
            let folder_filter = query
                .split('&')
                .find_map(|p| p.strip_prefix("folder_id="))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if folder_filter == Some("forbidden-folder") {
                return FfiMockResponse::json(
                    403,
                    &json!({ "error": "Forbidden", "message": "Folder access denied" }),
                );
            }
            if folder_filter == Some("missing-folder") {
                return FfiMockResponse::json(404, &json!({ "error": "Folder not found" }));
            }
            let payload = g
                .remote_graph
                .clone()
                .unwrap_or_else(|| json!({ "nodes": [], "edges": [] }));
            if let Some(fid) = folder_filter {
                let nodes: Vec<Value> = payload["nodes"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|n| n["folder_id"].as_str() == Some(fid))
                    .collect();
                let ids: HashSet<String> = nodes
                    .iter()
                    .filter_map(|n| n["id"].as_str().map(ToOwned::to_owned))
                    .collect();
                let edges: Vec<Value> = payload["edges"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| {
                        e["source"].as_str().is_some_and(|s| ids.contains(s))
                            && e["target"].as_str().is_some_and(|t| ids.contains(t))
                    })
                    .collect();
                FfiMockResponse::json(200, &json!({ "nodes": nodes, "edges": edges }))
            } else {
                FfiMockResponse::json(200, &payload)
            }
        }
        ("POST", "/v1/search") => {
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            g.last_search_body = Some(parsed.clone());
            let q = parsed["query"].as_str().unwrap_or("").trim().to_owned();
            let mode = parsed["mode"].as_str().unwrap_or("hybrid");
            if !matches!(mode, "hybrid" | "keyword" | "semantic") {
                return FfiMockResponse::json(400, &json!({ "error": "invalid mode" }));
            }
            let mode_used = match mode {
                "keyword" => "fts5_only",
                "semantic" => "semantic_only",
                _ => "hybrid",
            };
            let folder_filter = parsed["folder_id"].as_str();
            let kind_filter = parsed["kind"].as_str();
            let limit = parsed["limit"].as_u64().unwrap_or(20) as usize;
            let offset = parsed["offset"].as_u64().unwrap_or(0) as usize;
            let filtered: Vec<Value> = g
                .remote_search_results
                .iter()
                .filter(|r| {
                    if let Some(fid) = folder_filter
                        && r["folder_id"].as_str() != Some(fid)
                    {
                        return false;
                    }
                    if let Some(k) = kind_filter
                        && r["kind"].as_str() != Some(k)
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            let total = filtered.len();
            let page: Vec<Value> = filtered.into_iter().skip(offset).take(limit).collect();
            FfiMockResponse::json(
                200,
                &json!({
                    "query": q,
                    "mode_requested": mode,
                    "mode_used": mode_used,
                    "degraded": false,
                    "total": total,
                    "limit": limit,
                    "offset": offset,
                    "results": page
                }),
            )
        }
        ("GET", p) if p.starts_with("/v1/ai/reindex/") => {
            let item_id = p.trim_start_matches("/v1/ai/reindex/");
            if item_id == "remote-forbidden" {
                return FfiMockResponse::json(
                    403,
                    &json!({ "error": "Forbidden", "message": "Folder access denied" }),
                );
            }
            if let Some(status) = g.ai_statuses.get(item_id) {
                FfiMockResponse::json(200, status)
            } else {
                FfiMockResponse::json(404, &json!({ "error": "Item not found" }))
            }
        }
        ("POST", p) if p.starts_with("/v1/ai/reindex/") => {
            let item_id = p.trim_start_matches("/v1/ai/reindex/");
            if item_id == "remote-forbidden" {
                return FfiMockResponse::json(
                    403,
                    &json!({ "error": "Forbidden", "message": "Folder access denied" }),
                );
            }
            if g.ai_statuses.contains_key(item_id) {
                FfiMockResponse::json(
                    202,
                    &json!({
                        "item_id": item_id,
                        "queued": true,
                        "ai_index_status": "pending"
                    }),
                )
            } else {
                FfiMockResponse::json(404, &json!({ "error": "Item not found" }))
            }
        }
        ("GET", p) if p.starts_with("/v1/config/") => {
            if is_folder_scoped {
                return FfiMockResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Folder-scoped tokens cannot access global config"
                    }),
                );
            }
            let key = p.trim_start_matches("/v1/config/").trim();
            if key.is_empty() || key.len() > 128 {
                return FfiMockResponse::json(400, &json!({ "error": "Invalid config key" }));
            }
            if let Some(entry) = g.configs.get(key) {
                let mut resp = FfiMockResponse::json(200, entry);
                if let Some(rev) = entry["revision"].as_u64() {
                    resp.headers.push(("ETag".to_owned(), format!("\"{rev}\"")));
                }
                resp
            } else {
                FfiMockResponse::json(404, &json!({ "error": "Config entry not found" }))
            }
        }
        ("PUT", p) if p.starts_with("/v1/config/") => {
            if is_folder_scoped {
                return FfiMockResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Folder-scoped tokens cannot access global config"
                    }),
                );
            }
            let key = p.trim_start_matches("/v1/config/").trim().to_owned();
            if key.is_empty() || key.len() > 128 {
                return FfiMockResponse::json(400, &json!({ "error": "Invalid config key" }));
            }
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            let Some(value) = parsed.get("value").cloned() else {
                return FfiMockResponse::json(400, &json!({ "error": "Config value is required" }));
            };
            let base_rev = parsed.get("base_revision").and_then(Value::as_u64);
            let updated_at = 6_000 + g.seq as i64;
            if let Some(existing) = g.configs.get(&key).cloned() {
                let current_rev = existing["revision"].as_u64().unwrap_or(1);
                if let Some(expected) = base_rev
                    && expected != current_rev
                {
                    let mut resp = FfiMockResponse::json(
                        409,
                        &json!({
                            "error": "Config revision conflict",
                            "current_revision": current_rev,
                            "base_revision": expected
                        }),
                    );
                    resp.headers
                        .push(("ETag".to_owned(), format!("\"{current_rev}\"")));
                    return resp;
                }
                let next_rev = current_rev + 1;
                let next_entry = json!({
                    "key": key,
                    "value": value,
                    "revision": next_rev,
                    "updated_at": updated_at
                });
                g.configs.insert(key, next_entry.clone());
                let mut resp = FfiMockResponse::json(200, &next_entry);
                resp.headers
                    .push(("ETag".to_owned(), format!("\"{next_rev}\"")));
                resp
            } else {
                if base_rev.is_some() {
                    return FfiMockResponse::json(
                        409,
                        &json!({ "error": "Config entry not found for base_revision" }),
                    );
                }
                let entry = json!({
                    "key": key,
                    "value": value,
                    "revision": 1,
                    "updated_at": updated_at
                });
                g.configs.insert(key, entry.clone());
                let mut resp = FfiMockResponse::json(200, &entry);
                resp.headers.push(("ETag".to_owned(), "\"1\"".to_owned()));
                resp
            }
        }
        ("GET", "/v1/auth/vault/params") => {
            if is_folder_scoped {
                return FfiMockResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Owner scope required"
                    }),
                );
            }
            match &g.vault_params {
                Some(params) => FfiMockResponse::json(200, params),
                None => FfiMockResponse::json(
                    200,
                    &json!({
                        "configured": false,
                        "vault_kdf_salt": null,
                        "vault_key_check": null,
                        "updated_at": null
                    }),
                ),
            }
        }
        ("PUT", "/v1/auth/vault/setup") => {
            if is_folder_scoped {
                return FfiMockResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Owner scope required"
                    }),
                );
            }
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            g.last_vault_setup_body = Some(parsed.clone());
            let overwrite = parsed["overwrite"].as_bool() == Some(true);
            if g.vault_params.is_some() && !overwrite {
                return FfiMockResponse::json(
                    409,
                    &json!({ "error": "Vault is already configured" }),
                );
            }
            let mut rekeyed_count = 0usize;
            if let Some(rekeyed) = parsed["rekeyed_revisions"].as_array() {
                if !rekeyed.is_empty() && !overwrite {
                    return FfiMockResponse::json(
                        400,
                        &json!({ "error": "rekeyed_revisions requires overwrite: true" }),
                    );
                }
                for rr in rekeyed {
                    let Some(rev_id) = rr["id"].as_str() else {
                        continue;
                    };
                    let Some(item_id) = rr["item_id"].as_str() else {
                        continue;
                    };
                    let Some(rev_num) = rr["revision"].as_u64() else {
                        continue;
                    };
                    let Some(meta_raw) = rr["encryption_meta_json"].as_str() else {
                        continue;
                    };
                    let Ok(meta_val) = serde_json::from_str::<Value>(meta_raw) else {
                        continue;
                    };
                    if let Some(revs) = g.revisions.get_mut(item_id) {
                        for rev_row in revs.iter_mut() {
                            if rev_row["id"].as_str() == Some(rev_id)
                                && rev_row["revision"].as_u64() == Some(rev_num)
                                && rev_row["encryption_mode"].as_str() == Some("e2ee_v1")
                            {
                                rev_row["encryption_meta"] = meta_val.clone();
                                if let Some(content) = rr["content_inline"].as_str() {
                                    rev_row["content_inline"] = json!(content);
                                }
                                rekeyed_count += 1;
                            }
                        }
                    }
                }
            }
            let stored = json!({
                "configured": true,
                "vault_kdf_salt": parsed["vault_kdf_salt"],
                "vault_key_check": parsed["vault_key_check"],
                "updated_at": 1_700_000_000_000_i64
            });
            g.vault_params = Some(stored.clone());
            let mut resp = stored;
            resp["rekeyed_revisions"] = json!(rekeyed_count);
            FfiMockResponse::json(200, &resp)
        }
        ("GET", p) if p.starts_with("/v1/items/") && p.ends_with("/revisions") => {
            let item_id = p
                .trim_start_matches("/v1/items/")
                .trim_end_matches("/revisions");
            if g.revisions.contains_key(item_id) || g.items.contains_key(item_id) {
                let revs = g.revisions.get(item_id).cloned().unwrap_or_default();
                FfiMockResponse::json(200, &json!({ "item_id": item_id, "revisions": revs }))
            } else {
                FfiMockResponse::json(404, &json!({ "error": "Item not found" }))
            }
        }
        _ => FfiMockResponse::json(404, &json!({ "error": "Not found" })),
    }
}

#[test]
fn ffi_sync_now_auto_uploads_small_and_multipart_local_blobs() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("auto-blob.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path, blobs_dir, 64 * 1024 * 1024).expect("open");

    let small_bytes = b"ffi-auto-upload-small-blob".to_vec();
    let small_sha = ws
        .register_local_blob("image/png".to_string(), small_bytes.clone(), false)
        .expect("register small");
    ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("ffi-auto-small".to_string()),
            kind: FfiItemKind::Image,
            title: "Small Image".to_string(),
            content_inline: None,
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        Some(small_sha.clone()),
        Some("image/png".to_string()),
        "apple".to_string(),
    )
    .expect("create small item");

    let big_bytes = vec![0x3Cu8; 20 * 1024 * 1024 + 17];
    let big_sha = ws
        .register_local_blob("video/mp4".to_string(), big_bytes.clone(), false)
        .expect("register big");
    ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("ffi-auto-big".to_string()),
            kind: FfiItemKind::Video,
            title: "Large Video".to_string(),
            content_inline: None,
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        Some(big_sha.clone()),
        Some("video/mp4".to_string()),
        "apple".to_string(),
    )
    .expect("create big item");

    let server = FfiMockServer::start("pat_test");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-test".to_string()),
    })
    .expect("configure sync");

    let report = ws.sync_now().expect("sync_now auto uploads blobs");
    assert_eq!(report.pushed_acked, 2);
    assert_eq!(report.outbox_pending, 0);

    {
        let g = server.state.lock().unwrap();
        assert_eq!(
            g.blobs.get(&small_sha),
            Some(&(small_bytes, "image/png".to_owned()))
        );
        assert_eq!(
            g.blobs.get(&big_sha),
            Some(&(big_bytes, "video/mp4".to_owned()))
        );
        let multipart_create_idx = g
            .requests
            .iter()
            .position(|(m, p)| m == "POST" && p == "/v1/blobs/multipart/create")
            .expect("multipart create");
        let part_count = g
            .requests
            .iter()
            .filter(|(m, p)| m == "PUT" && p.contains("/part/"))
            .count();
        assert_eq!(part_count, 5);
        let push_idx = g
            .requests
            .iter()
            .position(|(m, p)| m == "POST" && p == "/v1/sync/push")
            .expect("sync push");
        assert!(multipart_create_idx < push_idx);
    }

    server.shutdown();
}

#[test]
fn ffi_upload_fetch_blob_and_thumbnail_routes_update_cache_and_meta() {
    let dir1 = TempDir::new().expect("tempdir 1");
    let db1 = dir1.path().join("w1.db").to_string_lossy().to_string();
    let blobs1 = dir1.path().join("blobs1").to_string_lossy().to_string();
    let ws1 = TypicaWorkspace::open(db1.clone(), blobs1, 16 * 1024 * 1024).expect("open ws1");

    let server = FfiMockServer::start("pat_test");
    ws1.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-1".to_string()),
    })
    .expect("configure ws1");

    let media_bytes = b"ffi-uploaded-image-payload-123".to_vec();
    let sha = ws1
        .register_local_blob("image/jpeg".to_string(), media_bytes.clone(), false)
        .expect("register local blob");

    let thumb_v1 = b"thumb-webp-v1".to_vec();
    ws1.upload_blob_thumbnail(sha.clone(), thumb_v1.clone(), "image/webp".to_string())
        .expect("upload thumbnail 201");

    let expected_thumb_key = format!("thumbs/{}/{}/{sha}.webp", &sha[0..2], &sha[2..4]);
    let storage1 = Storage::open(&db1).expect("open storage1");
    let meta1 = storage1
        .get_blob_meta(&sha)
        .expect("get meta")
        .expect("meta exists");
    assert_eq!(
        meta1.thumb_r2_key.as_deref(),
        Some(expected_thumb_key.as_str())
    );
    drop(storage1);

    ws1.upload_blob(sha.clone()).expect("upload_blob");

    let thumb_v2 = b"thumb-png-v2".to_vec();
    ws1.upload_blob_thumbnail(sha.clone(), thumb_v2.clone(), "image/png".to_string())
        .expect("upload thumbnail 200 overwrite");

    assert_eq!(
        ws1.fetch_blob_thumbnail(sha.clone())
            .expect("fetch existing thumbnail"),
        Some(thumb_v2)
    );
    let missing_sha = mock_sha256_hex(b"no-thumbnail-for-this-sha");
    assert_eq!(
        ws1.fetch_blob_thumbnail(missing_sha)
            .expect("fetch missing thumbnail"),
        None
    );

    assert!(matches!(
        ws1.upload_blob("bad-sha".to_string()),
        Err(FfiError::InvalidInput { .. })
    ));
    assert!(matches!(
        ws1.upload_blob(mock_sha256_hex(b"not-in-cache")),
        Err(FfiError::NotFound { .. })
    ));
    assert!(matches!(
        ws1.upload_blob_thumbnail(sha.clone(), Vec::new(), "image/webp".to_string()),
        Err(FfiError::InvalidInput { .. })
    ));

    let dir2 = TempDir::new().expect("tempdir 2");
    let db2 = dir2.path().join("w2.db").to_string_lossy().to_string();
    let blobs2 = dir2.path().join("blobs2").to_string_lossy().to_string();
    let ws2 =
        TypicaWorkspace::open(db2.clone(), blobs2.clone(), 16 * 1024 * 1024).expect("open ws2");
    ws2.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-2".to_string()),
    })
    .expect("configure ws2");

    assert!(
        ws2.get_cached_blob(sha.clone())
            .expect("get cached before fetch")
            .is_none()
    );
    let fetched = ws2
        .fetch_blob(sha.clone(), true)
        .expect("fetch_blob from server");
    assert_eq!(fetched, media_bytes);
    assert_eq!(
        ws2.get_cached_blob(sha.clone())
            .expect("get cached after fetch"),
        Some(media_bytes.clone())
    );

    let storage2 = Storage::open(&db2).expect("open storage2");
    let meta2 = storage2
        .get_blob_meta(&sha)
        .expect("meta2")
        .expect("meta2 exists");
    assert_eq!(meta2.mime_type, "image/jpeg");
    assert_eq!(meta2.byte_size, media_bytes.len() as u64);
    let cache2 = BlobCache::new(&blobs2, 16 * 1024 * 1024).expect("cache2");
    let entries2 = cache2.list_entries(&storage2).expect("list entries2");
    assert_eq!(entries2.len(), 1);
    assert!(entries2[0].pinned);

    let get_count_before = server
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p)| m == "GET" && p == &format!("/v1/blobs/{sha}"))
        .count();
    let fetched_again = ws2
        .fetch_blob(sha.clone(), true)
        .expect("fetch_blob cache hit");
    assert_eq!(fetched_again, media_bytes);
    let get_count_after = server
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p)| m == "GET" && p == &format!("/v1/blobs/{sha}"))
        .count();
    assert_eq!(get_count_before, get_count_after);

    server.shutdown();
}

#[test]
fn ffi_watch_sync_once_handles_ws_events_pushes_reconnects_and_refreshes_vault_index() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("watch.db").to_string_lossy().to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path, blobs_dir, 16 * 1024 * 1024).expect("open workspace");

    let setup = ws
        .setup_vault("watch-vault-pass".to_string())
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("watch-vault-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let local_blob = b"watch-pushed-local-blob".to_vec();
    let local_sha = ws
        .register_local_blob(
            "application/octet-stream".to_string(),
            local_blob.clone(),
            false,
        )
        .expect("register blob");
    ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("watch-local-blob-item".to_string()),
            kind: FfiItemKind::File,
            title: "Local Watch Blob".to_string(),
            content_inline: None,
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        Some(local_sha.clone()),
        Some("application/octet-stream".to_string()),
        "apple".to_string(),
    )
    .expect("create local blob item");

    let server = FfiMockServer::start("pat_test");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-watch".to_string()),
    })
    .expect("configure sync");

    let immediate_zero = ws
        .watch_sync_once(Some(0), Some(5), true)
        .expect("watch max_events=0");
    assert_eq!(immediate_zero.events_received, 0);
    assert_eq!(immediate_zero.stop_reason, "max_events");

    let enc1 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "watch-remote-e2ee-1",
        "Remote Watch Secret 1",
        Some("WatchVaultToken111"),
    )
    .expect("encrypt item 1");

    let state_ref = Arc::clone(&server.state);
    let ws_tx_1 = server.ws_tx.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if state_ref.lock().unwrap().ws_connections >= 1
                && state_ref
                    .lock()
                    .unwrap()
                    .items
                    .contains_key("watch-local-blob-item")
            {
                break;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let seq = {
            let mut g = state_ref.lock().unwrap();
            g.tags.insert(
                "tag-watch-1".to_owned(),
                json!({
                    "id": "tag-watch-1",
                    "name": "WatchAlphaTag",
                    "color": null,
                    "created_at": 1_500,
                    "deleted_at": null
                }),
            );
            let seq = g.next_seq();
            g.items.insert(
                "watch-remote-e2ee-1".to_owned(),
                json!({
                    "id": "watch-remote-e2ee-1",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "title": ENCRYPTED_TITLE_PLACEHOLDER,
                    "content_inline": enc1.content_inline,
                    "folder_id": null,
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": enc1.encryption_meta,
                    "ai_index_status": "disabled",
                    "pinned": false,
                    "revision": 1,
                    "created_at": 2_000,
                    "updated_at": 2_000,
                    "deleted_at": null,
                    "tags": [{
                        "id": "tag-watch-1",
                        "name": "WatchAlphaTag",
                        "color": null
                    }],
                    "backlinks": [],
                    "outgoing_links": []
                }),
            );
            g.sync_log.push(json!({
                "seq": seq,
                "entity_type": "item",
                "entity_id": "watch-remote-e2ee-1",
                "op": "upsert",
                "payload": null,
                "created_at": 2_000
            }));
            seq
        };
        let msg = json!({
            "seq": seq,
            "entity_type": "item",
            "entity_id": "watch-remote-e2ee-1",
            "op": "upsert"
        })
        .to_string();
        let _ = ws_tx_1.send(FfiWsMessage(msg));
    });

    let report1: FfiWatchReport = ws
        .watch_sync_once(Some(1), Some(5), false)
        .expect("watch_sync_once 1");
    assert_eq!(report1.events_received, 1);
    assert!(report1.pulls_run >= 1);
    assert!(report1.pushes_run >= 1);
    assert!(report1.last_synced_seq >= 2);
    assert_eq!(report1.stop_reason, "max_events");
    assert_eq!(ws.outbox_pending_count().expect("outbox empty"), 0);
    assert_eq!(
        server.state.lock().unwrap().blobs.get(&local_sha),
        Some(&(local_blob, "application/octet-stream".to_owned()))
    );

    let hits1 = ws
        .search("WatchVaultToken111".to_string(), None, None, 10, 0)
        .expect("search vault after watch");
    assert_eq!(hits1.len(), 1);
    assert_eq!(hits1[0].item_id, "watch-remote-e2ee-1");

    {
        let mut g = server.state.lock().unwrap();
        g.drop_next_ws = true;
    }
    let baseline_ws = server.state.lock().unwrap().ws_connections;
    let enc2 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "watch-remote-e2ee-2",
        "Remote Watch Secret 2",
        Some("WatchReconnectToken222"),
    )
    .expect("encrypt item 2");
    let state_ref2 = Arc::clone(&server.state);
    let ws_tx_2 = server.ws_tx.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while state_ref2.lock().unwrap().ws_connections < baseline_ws + 2 {
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let seq = {
            let mut g = state_ref2.lock().unwrap();
            let seq_tag = g.next_seq();
            g.tags.insert(
                "tag-watch-1".to_owned(),
                json!({
                    "id": "tag-watch-1",
                    "name": "WatchRenamedTag777",
                    "color": null,
                    "created_at": 1_500,
                    "deleted_at": null
                }),
            );
            g.sync_log.push(json!({
                "seq": seq_tag,
                "entity_type": "tag",
                "entity_id": "tag-watch-1",
                "op": "upsert",
                "payload": null,
                "created_at": 2_900
            }));
            let seq = g.next_seq();
            g.items.insert(
                "watch-remote-e2ee-2".to_owned(),
                json!({
                    "id": "watch-remote-e2ee-2",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "title": ENCRYPTED_TITLE_PLACEHOLDER,
                    "content_inline": enc2.content_inline,
                    "folder_id": null,
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": enc2.encryption_meta,
                    "ai_index_status": "disabled",
                    "pinned": false,
                    "revision": 1,
                    "created_at": 3_000,
                    "updated_at": 3_000,
                    "deleted_at": null,
                    "tags": [],
                    "backlinks": [],
                    "outgoing_links": []
                }),
            );
            g.sync_log.push(json!({
                "seq": seq,
                "entity_type": "item",
                "entity_id": "watch-remote-e2ee-2",
                "op": "upsert",
                "payload": null,
                "created_at": 3_000
            }));
            seq
        };
        let msg = json!({
            "seq": seq,
            "entity_type": "item",
            "entity_id": "watch-remote-e2ee-2",
            "op": "upsert"
        })
        .to_string();
        let _ = ws_tx_2.send(FfiWsMessage(msg));
    });

    let report2 = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch_sync_once reconnect");
    assert_eq!(report2.events_received, 1);
    assert!(report2.reconnects >= 1);
    assert_eq!(report2.stop_reason, "max_events");

    let hits2 = ws
        .search("WatchReconnectToken222".to_string(), None, None, 10, 0)
        .expect("search vault after reconnect");
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0].item_id, "watch-remote-e2ee-2");

    let tag_hits = ws
        .search("WatchRenamedTag777".to_string(), None, None, 10, 0)
        .expect("search vault after tag mutation");
    assert_eq!(tag_hits.len(), 1);
    assert_eq!(tag_hits[0].item_id, "watch-remote-e2ee-1");

    let report_timeout = ws
        .watch_sync_once(Some(5), Some(1), true)
        .expect("watch_sync_once timeout");
    assert_eq!(report_timeout.events_received, 0);
    assert_eq!(report_timeout.stop_reason, "timeout");

    server.shutdown();
}

#[test]
fn ffi_watch_sync_once_refreshes_vault_index_after_partially_failed_multipage_pull() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("watch_partial.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path, blobs_dir, 16 * 1024 * 1024).expect("open workspace");

    let setup = ws
        .setup_vault("watch-partial-pass".to_string())
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("watch-partial-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let server = FfiMockServer::start("pat_test");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-watch-partial".to_string()),
    })
    .expect("configure sync");

    let enc0 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "watch-partial-initial",
        "Initial Pull Secret",
        Some("InitialPullToken000"),
    )
    .expect("encrypt item 0");
    let enc1 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "watch-partial-page1",
        "Partial Page 1 Secret",
        Some("PartialPageVaultToken888"),
    )
    .expect("encrypt item 1");
    let enc2 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "watch-partial-page2",
        "Partial Page 2 Secret",
        Some("FailedPageVaultToken999"),
    )
    .expect("encrypt item 2");

    {
        let mut g = server.state.lock().unwrap();
        let seq0 = g.next_seq();
        g.items.insert(
            "watch-partial-initial".to_owned(),
            json!({
                "id": "watch-partial-initial",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "title": ENCRYPTED_TITLE_PLACEHOLDER,
                "content_inline": enc0.content_inline,
                "folder_id": null,
                "encryption_mode": "e2ee_v1",
                "encryption_meta": enc0.encryption_meta,
                "ai_index_status": "disabled",
                "pinned": false,
                "revision": 1,
                "created_at": 1_000,
                "updated_at": 1_000,
                "deleted_at": null,
                "tags": [],
                "backlinks": [],
                "outgoing_links": []
            }),
        );
        g.sync_log.push(json!({
            "seq": seq0,
            "entity_type": "item",
            "entity_id": "watch-partial-initial",
            "op": "upsert",
            "payload": null,
            "created_at": 1_000
        }));
    }

    let ws_bg = Arc::clone(&ws);
    let state_ref = Arc::clone(&server.state);
    let ws_tx = server.ws_tx.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let initial_indexed = ws_bg
                .search("InitialPullToken000".to_string(), None, None, 10, 0)
                .map(|hits| hits.len() == 1)
                .unwrap_or(false);
            if initial_indexed && state_ref.lock().unwrap().ws_connections >= 1 {
                break;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        let seq1 = {
            let mut g = state_ref.lock().unwrap();
            let seq1 = g.next_seq();
            g.items.insert(
                "watch-partial-page1".to_owned(),
                json!({
                    "id": "watch-partial-page1",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "title": ENCRYPTED_TITLE_PLACEHOLDER,
                    "content_inline": enc1.content_inline,
                    "folder_id": null,
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": enc1.encryption_meta,
                    "ai_index_status": "disabled",
                    "pinned": false,
                    "revision": 1,
                    "created_at": 2_000,
                    "updated_at": 2_000,
                    "deleted_at": null,
                    "tags": [],
                    "backlinks": [],
                    "outgoing_links": []
                }),
            );
            g.sync_log.push(json!({
                "seq": seq1,
                "entity_type": "item",
                "entity_id": "watch-partial-page1",
                "op": "upsert",
                "payload": null,
                "created_at": 2_000
            }));
            let seq2 = g.next_seq();
            g.items.insert(
                "watch-partial-page2".to_owned(),
                json!({
                    "id": "watch-partial-page2",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "title": ENCRYPTED_TITLE_PLACEHOLDER,
                    "content_inline": enc2.content_inline,
                    "folder_id": null,
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": enc2.encryption_meta,
                    "ai_index_status": "disabled",
                    "pinned": false,
                    "revision": 1,
                    "created_at": 3_000,
                    "updated_at": 3_000,
                    "deleted_at": null,
                    "tags": [],
                    "backlinks": [],
                    "outgoing_links": []
                }),
            );
            g.sync_log.push(json!({
                "seq": seq2,
                "entity_type": "item",
                "entity_id": "watch-partial-page2",
                "op": "upsert",
                "payload": null,
                "created_at": 3_000
            }));
            g.delta_page_limit = Some(1);
            g.fail_delta_since_seq = Some(seq1);
            seq1
        };

        let msg = json!({
            "seq": seq1,
            "entity_type": "item",
            "entity_id": "watch-partial-page1",
            "op": "upsert"
        })
        .to_string();
        let _ = ws_tx.send(FfiWsMessage(msg));
    });

    let report = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch_sync_once partial pull");
    assert_eq!(report.events_received, 1);
    assert_eq!(report.pulls_run, 1);
    assert_eq!(report.last_synced_seq, 2);
    assert_eq!(report.stop_reason, "max_events");

    let initial_hits = ws
        .search("InitialPullToken000".to_string(), None, None, 10, 0)
        .expect("search initial item");
    assert_eq!(initial_hits.len(), 1);
    assert_eq!(initial_hits[0].item_id, "watch-partial-initial");

    let partial_hits = ws
        .search("PartialPageVaultToken888".to_string(), None, None, 10, 0)
        .expect("search partially applied page 1 item");
    assert_eq!(partial_hits.len(), 1);
    assert_eq!(partial_hits[0].item_id, "watch-partial-page1");

    let failed_hits = ws
        .search("FailedPageVaultToken999".to_string(), None, None, 10, 0)
        .expect("search unapplied page 2 item");
    assert_eq!(failed_hits.len(), 0);

    server.state.lock().unwrap().fail_delta_since_seq = None;
    let recovered = ws.pull_now().expect("pull remaining page 2");
    assert_eq!(recovered.last_synced_seq, 3);
    let recovered_hits = ws
        .search("FailedPageVaultToken999".to_string(), None, None, 10, 0)
        .expect("search page 2 item after recovery");
    assert_eq!(recovered_hits.len(), 1);
    assert_eq!(recovered_hits[0].item_id, "watch-partial-page2");

    server.shutdown();
}

#[test]
fn ffi_upload_blob_thumbnail_rejects_encrypted_blob_meta_and_e2ee_items() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("thumb-e2ee.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir, 16 * 1024 * 1024)
        .expect("open workspace");
    let setup = ws
        .setup_vault("thumb-vault-pass".to_string())
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("thumb-vault-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let server = FfiMockServer::start("pat_thumb_e2ee");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_thumb_e2ee".to_string()),
        device_id: Some("apple-thumb-e2ee".to_string()),
    })
    .expect("configure sync");

    let enc_meta_sha = ws
        .register_local_blob(
            "image/png".to_string(),
            b"encrypted-meta-blob".to_vec(),
            false,
        )
        .expect("register encrypted meta blob");
    let e2ee_item_sha = ws
        .register_local_blob("image/png".to_string(), b"e2ee-item-blob".to_vec(), false)
        .expect("register e2ee item blob");
    let deleted_e2ee_sha = ws
        .register_local_blob(
            "video/mp4".to_string(),
            b"deleted-e2ee-item-blob".to_vec(),
            false,
        )
        .expect("register deleted e2ee blob");
    let plain_sha = ws
        .register_local_blob("image/png".to_string(), b"plain-item-blob".to_vec(), false)
        .expect("register plain blob");

    let storage = Storage::open(&db_path).expect("open storage");
    let mut enc_meta = storage
        .get_blob_meta(&enc_meta_sha)
        .expect("get meta")
        .expect("meta exists");
    enc_meta.is_encrypted = true;
    storage.upsert_blob_meta(&enc_meta).expect("mark encrypted");

    let enc1 = encrypt_inline_item(&vmk, "vk_1", "ffi-e2ee-blob-item", "Secret Photo", None)
        .expect("encrypt item 1");
    storage
        .create_item(
            ItemCreate {
                id: Some("ffi-e2ee-blob-item".to_string()),
                kind: ItemKind::Image,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc1.content_inline,
                blob_sha256: Some(e2ee_item_sha.clone()),
                mime_type: Some("image/png".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc1.encryption_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .expect("create e2ee blob item");

    let enc2 = encrypt_inline_item(
        &vmk,
        "vk_1",
        "ffi-deleted-e2ee-blob-item",
        "Deleted Secret Video",
        None,
    )
    .expect("encrypt item 2");
    storage
        .create_item(
            ItemCreate {
                id: Some("ffi-deleted-e2ee-blob-item".to_string()),
                kind: ItemKind::Video,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc2.content_inline,
                blob_sha256: Some(deleted_e2ee_sha.clone()),
                mime_type: Some("video/mp4".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc2.encryption_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .expect("create deleted e2ee blob item");
    storage
        .delete_item("ffi-deleted-e2ee-blob-item", false, "owner", 1_100)
        .expect("soft delete e2ee item");
    drop(storage);

    ws.create_item_with_blob(
        FfiItemCreate {
            id: Some("ffi-plain-blob-item".to_string()),
            kind: FfiItemKind::Image,
            title: "Public Photo".to_string(),
            content_inline: None,
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        Some(plain_sha.clone()),
        Some("image/png".to_string()),
        "apple".to_string(),
    )
    .expect("create plain item");

    let thumb_payload = b"plaintext-thumbnail-bytes".to_vec();
    let err_meta = ws.upload_blob_thumbnail(
        enc_meta_sha.clone(),
        thumb_payload.clone(),
        "image/webp".to_string(),
    );
    assert!(matches!(err_meta, Err(FfiError::InvalidInput { .. })));

    let err_item = ws.upload_blob_thumbnail(
        e2ee_item_sha.clone(),
        thumb_payload.clone(),
        "image/webp".to_string(),
    );
    assert!(matches!(err_item, Err(FfiError::InvalidInput { .. })));

    let err_deleted = ws.upload_blob_thumbnail(
        deleted_e2ee_sha.clone(),
        thumb_payload.clone(),
        "image/webp".to_string(),
    );
    assert!(matches!(err_deleted, Err(FfiError::InvalidInput { .. })));

    ws.lock_vault();
    let err_locked = ws.upload_blob_thumbnail(
        e2ee_item_sha.clone(),
        thumb_payload.clone(),
        "image/webp".to_string(),
    );
    assert!(matches!(err_locked, Err(FfiError::InvalidInput { .. })));

    ws.upload_blob_thumbnail(plain_sha.clone(), thumb_payload, "image/webp".to_string())
        .expect("plain blob thumbnail upload succeeds");

    let g = server.state.lock().unwrap();
    assert!(!g.thumbs.contains_key(&enc_meta_sha));
    assert!(!g.thumbs.contains_key(&e2ee_item_sha));
    assert!(!g.thumbs.contains_key(&deleted_e2ee_sha));
    assert!(g.thumbs.contains_key(&plain_sha));
    let thumb_puts: Vec<&str> = g
        .requests
        .iter()
        .filter(|(m, p)| m == "PUT" && p.starts_with("/v1/blobs/thumb/"))
        .map(|(_, p)| p.as_str())
        .collect();
    assert_eq!(
        thumb_puts,
        vec![format!("/v1/blobs/thumb/{plain_sha}").as_str()]
    );
    drop(g);

    server.shutdown();
}

#[test]
fn ffi_graph_remote_search_and_ai_reindex_enforce_vault_isolation_and_typed_errors() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("graph_ai.db").to_string_lossy().to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path, blobs_dir, 16 * 1024 * 1024).expect("open");

    let _setup = ws
        .setup_vault("ffi-graph-pass".to_string())
        .expect("setup vault");

    let work = ws
        .create_folder("Work".to_string(), None, false)
        .expect("create work");
    let personal = ws
        .create_folder("Personal".to_string(), None, false)
        .expect("create personal");
    let vault_root = ws
        .create_folder("VaultRoot".to_string(), None, true)
        .expect("create vault root");
    let vault_child = ws
        .create_folder("VaultChild".to_string(), Some(vault_root.id.clone()), false)
        .expect("create vault child");

    let target = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-node-target".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Target Architecture".to_string(),
                content_inline: Some("Target body".to_string()),
                folder_id: Some(work.id.clone()),
                tag_names: vec![],
                pinned: true,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create target");
    let source = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-node-source".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Source Note".to_string(),
                content_inline: Some(
                    "Link to [[ffi-node-target]] and ![[ffi-node-personal]]".to_string(),
                ),
                folder_id: Some(work.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create source");
    let _personal_item = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-node-personal".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Personal Note".to_string(),
                content_inline: Some("Personal body".to_string()),
                folder_id: Some(personal.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create personal");

    let _source_reloaded = ws
        .patch_item(
            source.item.id.clone(),
            FfiItemPatch {
                title: None,
                content_inline: Some(
                    "Link to [[ffi-node-target]] and ![[ffi-node-personal]]".to_string(),
                ),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: source.item.revision,
            },
            "apple".to_string(),
        )
        .expect("relink source");

    let vault_item = ws
        .create_item(
            FfiItemCreate {
                id: Some("ffi-node-vault".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Secret Graph Title".to_string(),
                content_inline: Some("Secret body".to_string()),
                folder_id: Some(vault_child.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create vault item");
    assert_eq!(vault_item.item.encryption_mode, FfiEncryptionMode::E2eeV1);

    let unlocked_excl = ws.query_graph(None, false).expect("query_graph excl");
    let excl_ids: HashSet<&str> = unlocked_excl.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        excl_ids,
        HashSet::from(["ffi-node-target", "ffi-node-source", "ffi-node-personal"])
    );
    assert_eq!(unlocked_excl.edges.len(), 2);

    let unlocked_incl = ws.query_graph(None, true).expect("query_graph incl");
    let vault_node = unlocked_incl
        .nodes
        .iter()
        .find(|n| n.id == "ffi-node-vault")
        .expect("vault node present when unlocked");
    assert_eq!(vault_node.title, "Secret Graph Title");
    assert!(vault_node.from_vault);

    let work_only = ws
        .query_graph(Some(work.id.clone()), true)
        .expect("query_graph work");
    assert_eq!(work_only.nodes.len(), 2);
    assert_eq!(work_only.edges.len(), 1);
    assert_eq!(work_only.edges[0].link_type, FfiLinkType::Reference);

    ws.lock_vault();
    let locked_incl = ws
        .query_graph(None, true)
        .expect("query_graph locked must exclude vault");
    let locked_ids: HashSet<&str> = locked_incl.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(!locked_ids.contains("ffi-node-vault"));
    assert_eq!(locked_ids.len(), 3);

    let preconfig_vault_err = ws.get_ai_index_status(vault_item.item.id.clone());
    assert!(matches!(
        preconfig_vault_err,
        Err(FfiError::InvalidInput { .. })
    ));

    let server = FfiMockServer::start("pat_graph_ai");
    {
        let mut g = server.state.lock().unwrap();
        g.remote_graph = Some(json!({
            "nodes": [
                {
                    "id": target.item.id,
                    "title": "Target Architecture",
                    "kind": "markdown",
                    "folder_id": work.id,
                    "pinned": true,
                    "updated_at": 100
                },
                {
                    "id": "remote-only-node",
                    "title": "Remote Only",
                    "kind": "markdown",
                    "folder_id": work.id,
                    "pinned": false,
                    "updated_at": 101
                },
                {
                    "id": vault_item.item.id,
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "folder_id": vault_child.id,
                    "pinned": false,
                    "updated_at": 102
                }
            ],
            "edges": [
                {
                    "source": "remote-only-node",
                    "target": target.item.id,
                    "link_type": "reference",
                    "context_snippet": "[[ffi-node-target]]"
                },
                {
                    "source": vault_item.item.id,
                    "target": target.item.id,
                    "link_type": "reference",
                    "context_snippet": null
                }
            ]
        }));
        g.remote_search_results = vec![
            json!({
                "item_id": target.item.id,
                "title": "Target Architecture",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "folder_id": work.id,
                "snippet": "Target body",
                "score": 0.032,
                "fts_rank": 1,
                "vector_rank": 2,
                "vector_score": 0.91,
                "tags": ["arch"],
                "created_at": 100,
                "updated_at": 100
            }),
            json!({
                "item_id": vault_item.item.id,
                "title": "[Encrypted]",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "folder_id": vault_child.id,
                "snippet": "",
                "score": 0.01,
                "fts_rank": null,
                "vector_rank": null,
                "vector_score": null,
                "tags": [],
                "created_at": 102,
                "updated_at": 102
            }),
        ];
        g.ai_statuses.insert(
            target.item.id.clone(),
            json!({
                "item_id": target.item.id,
                "ai_index_status": "indexed",
                "ai_enabled": true,
                "policy_reason": null,
                "revision": 1,
                "updated_at": 100
            }),
        );
    }

    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_graph_ai".to_string()),
        device_id: Some("apple-1".to_string()),
    })
    .expect("configure sync");

    let remote_graph = ws.fetch_remote_graph(None).expect("fetch_remote_graph");
    let remote_ids: HashSet<&str> = remote_graph.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        remote_ids,
        HashSet::from([target.item.id.as_str(), "remote-only-node"])
    );
    assert_eq!(remote_graph.edges.len(), 1);
    assert_eq!(remote_graph.edges[0].source, "remote-only-node");

    let forbidden_err = ws.fetch_remote_graph(Some("forbidden-folder".to_string()));
    assert!(matches!(forbidden_err, Err(FfiError::Auth { .. })));
    let not_found_err = ws.fetch_remote_graph(Some("missing-folder".to_string()));
    assert!(matches!(not_found_err, Err(FfiError::NotFound { .. })));

    let search_fts = ws
        .remote_search(
            "Target".to_string(),
            FfiRemoteSearchMode::Fts,
            Some(work.id.clone()),
            Some(FfiItemKind::Markdown),
            10,
            0,
        )
        .expect("remote_search fts");
    assert_eq!(search_fts.mode_requested, FfiRemoteSearchMode::Fts);
    assert_eq!(search_fts.mode_used, "fts5_only");
    assert_eq!(search_fts.results.len(), 1);
    assert_eq!(search_fts.results[0].item_id, target.item.id);
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .last_search_body
            .as_ref()
            .and_then(|v| v["mode"].as_str()),
        Some("keyword")
    );

    let search_hyb = ws
        .remote_search(
            "Target".to_string(),
            FfiRemoteSearchMode::Hybrid,
            None,
            None,
            20,
            0,
        )
        .expect("remote_search hybrid");
    assert_eq!(search_hyb.mode_requested, FfiRemoteSearchMode::Hybrid);
    assert_eq!(search_hyb.results.len(), 1);
    assert!(
        search_hyb
            .results
            .iter()
            .all(|h| h.item_id != vault_item.item.id)
    );

    let ai_status = ws
        .get_ai_index_status(target.item.id.clone())
        .expect("get_ai_index_status");
    assert_eq!(ai_status.ai_index_status, FfiAiIndexStatus::Indexed);
    assert!(ai_status.ai_enabled);

    let ai_reindex = ws
        .trigger_ai_reindex(target.item.id.clone())
        .expect("trigger_ai_reindex");
    assert!(ai_reindex.queued);
    assert_eq!(ai_reindex.ai_index_status, FfiAiIndexStatus::Pending);

    assert!(matches!(
        ws.get_ai_index_status(vault_item.item.id.clone()),
        Err(FfiError::InvalidInput { .. })
    ));
    assert!(matches!(
        ws.trigger_ai_reindex(vault_item.item.id.clone()),
        Err(FfiError::InvalidInput { .. })
    ));
    assert!(matches!(
        ws.get_ai_index_status("remote-forbidden".to_string()),
        Err(FfiError::Auth { .. })
    ));
    assert!(matches!(
        ws.trigger_ai_reindex("unknown-remote-id".to_string()),
        Err(FfiError::NotFound { .. })
    ));

    let g = server.state.lock().unwrap();
    assert!(
        !g.requests
            .iter()
            .any(|(_, p)| p.contains(&vault_item.item.id))
    );
    drop(g);

    server.shutdown();
}

#[test]
fn ffi_remote_config_ai_global_policy_conflict_scope_and_cache() {
    let dir = TempDir::new().expect("tempdir");
    let ws = TypicaWorkspace::open_in_memory(dir.path().to_string_lossy().to_string())
        .expect("open workspace");

    let initial_cached = ws
        .get_cached_ai_global_enabled()
        .expect("default cached policy");
    assert_eq!(initial_cached.key, "ai.global_enabled");
    assert!(initial_cached.enabled);
    assert!(!initial_cached.configured);
    assert_eq!(initial_cached.revision, None);

    assert!(matches!(
        ws.get_ai_global_enabled(),
        Err(FfiError::Auth { .. })
    ));

    let server = FfiMockServer::start("pat_cfg_owner");
    {
        let mut g = server.state.lock().unwrap();
        g.folder_scoped_token = Some("pat_cfg_scoped".to_owned());
    }

    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_cfg_owner".to_string()),
        device_id: Some("apple-1".to_string()),
    })
    .expect("configure owner sync");

    assert!(
        ws.get_remote_config("theme.active".to_string())
            .expect("missing remote config")
            .is_none()
    );
    let default_remote: FfiAiGlobalPolicy = ws
        .get_ai_global_enabled()
        .expect("default remote ai policy");
    assert!(default_remote.enabled);
    assert!(!default_remote.configured);
    assert_eq!(default_remote.revision, None);

    assert!(matches!(
        ws.put_remote_config("theme.active".to_string(), "{bad".to_string(), None),
        Err(FfiError::InvalidInput { .. })
    ));

    let created: FfiConfigEntry = ws
        .put_remote_config(
            "theme.active".to_string(),
            r#"{"name":"nord","fontSize":16}"#.to_string(),
            None,
        )
        .expect("put_remote_config create");
    assert_eq!(created.key, "theme.active");
    assert_eq!(created.revision, 1);
    let created_val: Value = serde_json::from_str(&created.value_json).expect("json");
    assert_eq!(created_val, json!({ "name": "nord", "fontSize": 16 }));

    let cached_cfg = ws
        .get_cached_config("theme.active".to_string())
        .expect("get_cached_config")
        .expect("cached entry");
    assert_eq!(cached_cfg.revision, 1);

    let conflict = ws.put_remote_config(
        "theme.active".to_string(),
        r#"{"name":"dracula"}"#.to_string(),
        Some(99),
    );
    assert!(matches!(conflict, Err(FfiError::Conflict { .. })));

    let updated = ws
        .put_remote_config(
            "theme.active".to_string(),
            r#"{"name":"dracula"}"#.to_string(),
            Some(1),
        )
        .expect("put_remote_config update");
    assert_eq!(updated.revision, 2);
    assert_eq!(
        ws.get_remote_config("theme.active".to_string())
            .expect("get_remote_config")
            .expect("present")
            .revision,
        2
    );

    let disabled = ws
        .set_ai_global_enabled(false, None)
        .expect("set_ai_global_enabled false");
    assert!(!disabled.enabled);
    assert!(disabled.configured);
    assert_eq!(disabled.revision, Some(1));
    assert_eq!(
        server.state.lock().unwrap().configs["ai.global_enabled"]["value"],
        json!(false)
    );

    let cached_after_disable = ws
        .get_cached_ai_global_enabled()
        .expect("cached ai policy after disable");
    assert!(!cached_after_disable.enabled);
    assert!(cached_after_disable.configured);
    assert_eq!(cached_after_disable.revision, Some(1));

    let ai_conflict = ws.set_ai_global_enabled(true, Some(99));
    assert!(matches!(ai_conflict, Err(FfiError::Conflict { .. })));

    let enabled = ws
        .set_ai_global_enabled(true, Some(1))
        .expect("set_ai_global_enabled true");
    assert!(enabled.enabled);
    assert_eq!(enabled.revision, Some(2));

    let listed = ws
        .list_cached_configs(Some("ai.".to_string()))
        .expect("list_cached_configs");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].key, "ai.global_enabled");

    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_cfg_scoped".to_string()),
        device_id: Some("mcp-scoped".to_string()),
    })
    .expect("configure scoped sync");

    assert!(matches!(
        ws.get_remote_config("theme.active".to_string()),
        Err(FfiError::Auth { .. })
    ));
    assert!(matches!(
        ws.set_ai_global_enabled(false, None),
        Err(FfiError::Auth { .. })
    ));

    let local_off = ws
        .set_local_ai_global_enabled(false, Some(2))
        .expect("set_local_ai_global_enabled");
    assert!(!local_off.enabled);
    assert_eq!(local_off.revision, Some(3));
    assert!(!ws.get_cached_ai_global_enabled().unwrap().enabled);
    assert_eq!(ws.outbox_pending_count().unwrap(), 1);

    let local_inferred = ws
        .set_local_ai_global_enabled(true, None)
        .expect("set_local_ai_global_enabled inferred base_revision");
    assert!(local_inferred.enabled);
    assert_eq!(local_inferred.revision, Some(4));
    assert_eq!(ws.outbox_pending_count().unwrap(), 2);

    server.shutdown();
}

#[test]
fn ffi_recover_vault_with_remote_sync_rejects_unconfigured_mismatch_and_dirty_sync() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("remote-rotate-reject.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
        .expect("open ws");
    let setup = ws
        .setup_vault("InitialPass!123".to_string())
        .expect("setup vault");

    let unconfigured = ws.recover_vault_with_remote_sync(
        setup.recovery_key_mnemonic.clone(),
        "NewPass!456".to_string(),
        "apple".to_string(),
    );
    assert!(matches!(unconfigured, Err(FfiError::Auth { .. })));

    let server = FfiMockServer::start("pat_test");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-1".to_string()),
    })
    .expect("configure sync");

    let empty_pass = ws.recover_vault_with_remote_sync(
        setup.recovery_key_mnemonic.clone(),
        "   ".to_string(),
        "apple".to_string(),
    );
    assert!(matches!(empty_pass, Err(FfiError::InvalidInput { .. })));

    let other_bundle =
        setup_vault_credentials("OtherDevice!999", KdfParams::interactive()).expect("other bundle");
    {
        let mut g = server.state.lock().unwrap();
        g.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": other_bundle.vault_kdf_salt,
            "vault_key_check": other_bundle.vault_key_check,
            "updated_at": 2_000
        }));
    }

    let mismatch = ws.recover_vault_with_remote_sync(
        setup.recovery_key_mnemonic.clone(),
        "NewPass!456".to_string(),
        "apple".to_string(),
    );
    assert!(matches!(mismatch, Err(FfiError::Conflict { .. })));
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(m, p)| m == "PUT" && p == "/v1/auth/vault/setup")
            .count(),
        0
    );

    {
        let mut g = server.state.lock().unwrap();
        g.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 1_000
        }));
        g.items.insert(
            "dirty-item-1".to_string(),
            json!({
                "id": "dirty-item-1",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "title": "Server Version",
                "content_inline": "server-body",
                "folder_id": null,
                "encryption_mode": "none",
                "encryption_meta": null,
                "ai_index_status": "pending",
                "byte_size": 11,
                "metadata": {},
                "pinned": false,
                "revision": 5,
                "created_at": 1_000,
                "updated_at": 1_000,
                "deleted_at": null,
                "tags": [],
                "backlinks": [],
                "outgoing_links": []
            }),
        );
    }

    ws.create_item(
        FfiItemCreate {
            id: Some("dirty-item-1".to_string()),
            kind: FfiItemKind::Markdown,
            title: "Local Version".to_string(),
            content_inline: Some("local-body".to_string()),
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        "apple".to_string(),
    )
    .expect("create dirty item");

    let dirty_err = ws.recover_vault_with_remote_sync(
        setup.recovery_key_mnemonic.clone(),
        "NewPass!456".to_string(),
        "apple".to_string(),
    );
    assert!(matches!(dirty_err, Err(FfiError::Conflict { .. })));
    assert!(server.state.lock().unwrap().last_vault_setup_body.is_none());

    let storage = Storage::open(&db_path).expect("open storage");
    assert_eq!(
        storage.get_sync_state("vault_kdf_salt").unwrap().as_deref(),
        Some(setup.vault_kdf_salt.as_str())
    );
    drop(storage);
    drop(ws);

    server.shutdown();
}

#[test]
fn ffi_recover_vault_with_remote_sync_pulls_rekeys_revisions_and_pushes() {
    let server = FfiMockServer::start("pat_test");

    let dir_a = TempDir::new().expect("dir_a");
    let ws_a = TypicaWorkspace::open(
        dir_a
            .path()
            .join("device-a.db")
            .to_string_lossy()
            .to_string(),
        dir_a.path().join("blobs").to_string_lossy().to_string(),
        8 * 1024 * 1024,
    )
    .expect("open ws_a");
    let setup_a = ws_a
        .setup_vault("PassOne!123".to_string())
        .expect("setup_a");
    {
        let mut g = server.state.lock().unwrap();
        g.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup_a.vault_kdf_salt,
            "vault_key_check": setup_a.vault_key_check,
            "updated_at": 1_000
        }));
    }
    ws_a.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-a".to_string()),
    })
    .expect("config ws_a");

    let created = ws_a
        .create_item(
            FfiItemCreate {
                id: Some("e2ee-remote-rev-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Secret V1".to_string(),
                content_inline: Some("Secret Body V1".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "apple-a".to_string(),
        )
        .expect("create e2ee");
    ws_a.sync_now().expect("sync v1");

    ws_a.patch_item(
        created.item.id.clone(),
        FfiItemPatch {
            title: Some("Secret V2".to_string()),
            content_inline: Some("Secret Body V2".to_string()),
            clear_content: false,
            folder_id: None,
            clear_folder: false,
            pinned: None,
            archived: None,
            tag_names: None,
            base_revision: created.item.revision,
        },
        "apple-a".to_string(),
    )
    .expect("patch e2ee");
    ws_a.sync_now().expect("sync v2");

    let dir_b = TempDir::new().expect("dir_b");
    let db_b = dir_b
        .path()
        .join("device-b.db")
        .to_string_lossy()
        .to_string();
    let blobs_b = dir_b.path().join("blobs").to_string_lossy().to_string();
    {
        let storage_a = Storage::open(dir_a.path().join("device-a.db")).expect("open storage_a");
        let wrapped = storage_a
            .get_sync_state("vault_wrapped_vmk_by_recovery")
            .unwrap()
            .unwrap();
        let storage_b = Storage::open(&db_b).expect("open storage_b");
        storage_b
            .set_sync_state("vault_kdf_salt", &setup_a.vault_kdf_salt, 100)
            .unwrap();
        storage_b
            .set_sync_state("vault_key_check", &setup_a.vault_key_check, 100)
            .unwrap();
        storage_b
            .set_sync_state("vault_wrapped_vmk_by_recovery", &wrapped, 100)
            .unwrap();
    }

    let ws_b =
        TypicaWorkspace::open(db_b.clone(), blobs_b.clone(), 8 * 1024 * 1024).expect("open ws_b");
    ws_b.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-b".to_string()),
    })
    .expect("config ws_b");
    assert!(!ws_b.is_vault_unlocked());

    let rotated: FfiVaultRotationResult = ws_b
        .recover_vault_with_remote_sync(
            setup_a.recovery_key_mnemonic.clone(),
            "PassTwo!456".to_string(),
            "apple-b".to_string(),
        )
        .expect("recover_vault_with_remote_sync");
    assert_eq!(rotated.rekeyed_items, 1);
    assert_eq!(rotated.rekeyed_revisions_count, 2);
    assert!(rotated.synced_remote);
    assert_eq!(rotated.pushed_acked, 1);
    assert_eq!(rotated.pending_outbox, 0);
    assert!(!rotated.incomplete_remote_rotation);
    assert!(rotated.push_error.is_none());
    assert_ne!(rotated.vault_kdf_salt, setup_a.vault_kdf_salt);
    assert_ne!(rotated.recovery_key_base32, setup_a.recovery_key_base32);
    assert!(ws_b.is_vault_unlocked());
    assert_eq!(ws_b.outbox_pending_count().unwrap(), 0);

    let new_vmk = typica_crypto::derive_vault_master_key("PassTwo!456", &rotated.vault_kdf_salt)
        .expect("derive new_vmk");
    {
        let g = server.state.lock().unwrap();
        let setup_body = g.last_vault_setup_body.as_ref().expect("setup body");
        assert_eq!(setup_body["overwrite"], true);
        let rekeyed_revs = setup_body["rekeyed_revisions"]
            .as_array()
            .expect("rekeyed_revisions");
        assert_eq!(rekeyed_revs.len(), 2);
        let srv_revs = &g.revisions["e2ee-remote-rev-1"];
        assert_eq!(srv_revs.len(), 3);
        let meta_r1: typica_crypto::EncryptionMeta =
            serde_json::from_value(srv_revs[0]["encryption_meta"].clone()).expect("rev1 meta");
        let dec_r1 = typica_crypto::decrypt_inline_item(
            &new_vmk,
            "e2ee-remote-rev-1",
            srv_revs[0]["content_inline"].as_str(),
            &meta_r1,
        )
        .expect("decrypt rekeyed server rev 1");
        assert_eq!(dec_r1.title, "Secret V1");
        assert_eq!(dec_r1.content_inline.as_deref(), Some("Secret Body V1"));

        let meta_r2: typica_crypto::EncryptionMeta =
            serde_json::from_value(srv_revs[1]["encryption_meta"].clone()).expect("rev2 meta");
        let dec_r2 = typica_crypto::decrypt_inline_item(
            &new_vmk,
            "e2ee-remote-rev-1",
            srv_revs[1]["content_inline"].as_str(),
            &meta_r2,
        )
        .expect("decrypt rekeyed server rev 2");
        assert_eq!(dec_r2.title, "Secret V2");
        assert_eq!(dec_r2.content_inline.as_deref(), Some("Secret Body V2"));

        let meta_r3: typica_crypto::EncryptionMeta =
            serde_json::from_value(srv_revs[2]["encryption_meta"].clone()).expect("rev3 meta");
        let dec_r3 = typica_crypto::decrypt_inline_item(
            &new_vmk,
            "e2ee-remote-rev-1",
            srv_revs[2]["content_inline"].as_str(),
            &meta_r3,
        )
        .expect("decrypt post-rotation pushed server rev 3");
        assert_eq!(dec_r3.title, "Secret V2");
        assert_eq!(dec_r3.content_inline.as_deref(), Some("Secret Body V2"));

        let srv_item_meta: typica_crypto::EncryptionMeta =
            serde_json::from_value(g.items["e2ee-remote-rev-1"]["encryption_meta"].clone())
                .expect("item meta");
        assert!(unwrap_dek(&new_vmk, &srv_item_meta.wrapped_dek, "e2ee-remote-rev-1").is_ok());
        assert_eq!(
            g.vault_params.as_ref().unwrap()["vault_kdf_salt"],
            rotated.vault_kdf_salt
        );
    }

    drop(ws_b);
    let reopened = TypicaWorkspace::open(db_b, blobs_b, 8 * 1024 * 1024).expect("reopen");
    assert!(
        !reopened
            .unlock_vault("PassOne!123".to_string())
            .expect("old pass rejected")
    );
    assert!(
        !reopened
            .unlock_vault_with_recovery_key(setup_a.recovery_key_mnemonic)
            .expect("old recovery rejected")
    );
    assert!(
        reopened
            .unlock_vault("PassTwo!456".to_string())
            .expect("new pass unlocks")
    );
    let detail = reopened
        .get_item("e2ee-remote-rev-1".to_string())
        .unwrap()
        .unwrap();
    assert_eq!(detail.item.title, "Secret V2");
    assert_eq!(
        detail.item.content_inline.as_deref(),
        Some("Secret Body V2")
    );
    assert_eq!(detail.item.revision, 3);
    let restored = reopened
        .restore_item_revision("e2ee-remote-rev-1".to_string(), 3, "apple-b".to_string())
        .expect("restore rotated revision 3");
    assert_eq!(restored.item.title, "Secret V2");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Secret Body V2")
    );

    server.shutdown();
}

#[test]
fn ffi_recover_vault_with_remote_sync_returns_partial_result_preserving_recovery_key_and_recovers_via_sync()
 {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("remote-rotate-incomplete.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let server = FfiMockServer::start("pat_test");

    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open");
    let setup = ws
        .setup_vault("PassOne!123".to_string())
        .expect("setup vault");
    {
        let mut g = server.state.lock().unwrap();
        g.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 1_000
        }));
    }
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-1".to_string()),
    })
    .expect("config sync");

    ws.create_item(
        FfiItemCreate {
            id: Some("e2ee-incomplete-1".to_string()),
            kind: FfiItemKind::Markdown,
            title: "Incomplete Secret".to_string(),
            content_inline: Some("Body".to_string()),
            folder_id: None,
            tag_names: vec![],
            pinned: false,
            encrypt: true,
        },
        "apple".to_string(),
    )
    .expect("create item");
    ws.sync_now().expect("initial sync");

    let pre_wrapped =
        server.state.lock().unwrap().items["e2ee-incomplete-1"]["encryption_meta"]["wrapped_dek"]
            .as_str()
            .unwrap()
            .to_string();

    {
        let mut g = server.state.lock().unwrap();
        g.queued_push_responses.push_back(FfiMockResponse::json(
            503,
            &json!({ "error": "Service Unavailable" }),
        ));
    }

    ws.lock_vault();
    let res = ws
        .recover_vault_with_remote_sync(
            setup.recovery_key_base32.clone(),
            "PassTwo!456".to_string(),
            "apple".to_string(),
        )
        .expect("post-rotation push failure must return partial rotation result");
    assert!(res.incomplete_remote_rotation);
    assert!(!res.synced_remote);
    assert_eq!(res.pending_outbox, 1);
    assert_eq!(res.rekeyed_items, 1);
    let push_err = res
        .push_error
        .as_deref()
        .expect("push_error must be present");
    assert!(
        push_err.contains("incomplete_remote_rotation")
            && push_err.contains("pending_outbox: 1")
            && push_err.contains("outbox"),
        "unexpected push_error: {push_err}"
    );
    assert!(!res.recovery_key_mnemonic.is_empty());
    assert!(!res.recovery_key_base32.is_empty());
    assert_ne!(res.recovery_key_base32, setup.recovery_key_base32);
    assert_ne!(res.recovery_key_mnemonic, setup.recovery_key_mnemonic);
    assert_ne!(res.vault_kdf_salt, setup.vault_kdf_salt);

    assert_eq!(ws.outbox_pending_count().unwrap(), 1);
    assert!(ws.is_vault_unlocked());
    assert_ne!(
        server.state.lock().unwrap().vault_params.as_ref().unwrap()["vault_kdf_salt"],
        setup.vault_kdf_salt
    );

    std::thread::sleep(Duration::from_millis(600));
    let synced = ws.sync_now().expect("follow-up sync completes rotation");
    assert_eq!(synced.pushed_acked, 1);
    assert_eq!(synced.outbox_pending, 0);
    assert_eq!(ws.outbox_pending_count().unwrap(), 0);

    let post_wrapped =
        server.state.lock().unwrap().items["e2ee-incomplete-1"]["encryption_meta"]["wrapped_dek"]
            .as_str()
            .unwrap()
            .to_string();
    assert_ne!(post_wrapped, pre_wrapped);

    ws.lock_vault();
    assert!(!ws.is_vault_unlocked());
    assert!(
        ws.unlock_vault_with_recovery_key(res.recovery_key_base32.clone())
            .expect("new recovery base32 unlocks")
    );
    ws.lock_vault();
    assert!(
        ws.unlock_vault_with_recovery_key(res.recovery_key_mnemonic.clone())
            .expect("new recovery mnemonic unlocks")
    );
    let detail = ws
        .get_item("e2ee-incomplete-1".to_string())
        .unwrap()
        .unwrap();
    assert_eq!(detail.item.title, "Incomplete Secret");
    assert_eq!(detail.item.content_inline.as_deref(), Some("Body"));

    server.shutdown();
}

#[test]
fn ffi_uniffi_kotlin_binding_generation_check() {
    let out_dir = TempDir::new().expect("tempdir");
    let out_utf8 = Utf8PathBuf::from_path_buf(out_dir.path().to_path_buf()).expect("utf8 path");
    generate(GenerateOptions {
        languages: vec![TargetLanguage::Kotlin],
        source: Utf8PathBuf::from("src:typica_ffi"),
        out_dir: out_utf8,
        crate_filter: Some("typica_ffi".to_string()),
        ..Default::default()
    })
    .expect("generate kotlin bindings");

    let kt_file = out_dir
        .path()
        .join("uniffi")
        .join("typica_ffi")
        .join("typica_ffi.kt");
    let kt_src = std::fs::read_to_string(&kt_file).expect("read generated kotlin");
    assert!(kt_src.contains("enum class FfiFolderAiPolicy"));
    assert!(kt_src.contains("data class FfiFolderPatch"));
    assert!(kt_src.contains("fun `updateFolder`(") || kt_src.contains("fun updateFolder("));
    assert!(kt_src.contains("fun `deleteTag`(") || kt_src.contains("fun deleteTag("));
    assert!(
        kt_src.contains("fun `validateKeymapOverridesJson`(")
            || kt_src.contains("fun validateKeymapOverridesJson(")
    );
    assert!(kt_src.contains("enum class FfiExportFormat"));
    assert!(kt_src.contains("data class FfiExportedItem"));
    assert!(kt_src.contains("fun `exportItem`(") || kt_src.contains("fun exportItem("));
}

#[test]
fn ffi_update_folder_delete_tag_and_sync_push() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("org-ops.db").to_string_lossy().to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let server = FfiMockServer::start("pat_test");

    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open ws");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("pat_test".to_string()),
        device_id: Some("apple-org".to_string()),
    })
    .expect("configure sync");

    let root = ws
        .create_folder("Projects".to_string(), None, false)
        .expect("create root");
    assert_eq!(root.ai_index_policy, FfiFolderAiPolicy::Inherit);

    let child = ws
        .create_folder("Specs".to_string(), Some(root.id.clone()), false)
        .expect("create child");
    let target_parent = ws
        .create_folder("Archive".to_string(), None, false)
        .expect("create archive");
    let vault = ws
        .create_folder("Vault".to_string(), None, true)
        .expect("create vault");

    let updated_root = ws
        .update_folder(
            root.id.clone(),
            FfiFolderPatch {
                name: Some("Engineering".to_string()),
                parent_id: None,
                clear_parent: false,
                icon: Some("folder.badge.gearshape".to_string()),
                clear_icon: false,
                sort_order: Some(42),
                ai_index_policy: Some(FfiFolderAiPolicy::Enabled),
            },
        )
        .expect("update root");
    assert_eq!(updated_root.name, "Engineering");
    assert_eq!(updated_root.icon.as_deref(), Some("folder.badge.gearshape"));
    assert_eq!(updated_root.sort_order, 42);
    assert_eq!(updated_root.ai_index_policy, FfiFolderAiPolicy::Enabled);

    let moved_child = ws
        .update_folder(
            child.id.clone(),
            FfiFolderPatch {
                name: None,
                parent_id: Some(target_parent.id.clone()),
                clear_parent: false,
                icon: None,
                clear_icon: false,
                sort_order: Some(7),
                ai_index_policy: Some(FfiFolderAiPolicy::Disabled),
            },
        )
        .expect("move child");
    assert_eq!(
        moved_child.parent_id.as_deref(),
        Some(target_parent.id.as_str())
    );
    assert_eq!(moved_child.sort_order, 7);
    assert_eq!(moved_child.ai_index_policy, FfiFolderAiPolicy::Disabled);

    let cleared_child = ws
        .update_folder(
            child.id.clone(),
            FfiFolderPatch {
                name: None,
                parent_id: None,
                clear_parent: true,
                icon: None,
                clear_icon: false,
                sort_order: None,
                ai_index_policy: None,
            },
        )
        .expect("clear parent");
    assert_eq!(cleared_child.parent_id, None);

    let cleared_icon = ws
        .update_folder(
            root.id.clone(),
            FfiFolderPatch {
                name: None,
                parent_id: None,
                clear_parent: false,
                icon: None,
                clear_icon: true,
                sort_order: None,
                ai_index_policy: None,
            },
        )
        .expect("clear icon");
    assert_eq!(cleared_icon.icon, None);

    let cycle_target = ws
        .create_folder("Sub".to_string(), Some(root.id.clone()), false)
        .expect("create sub");
    let cycle_err = ws.update_folder(
        root.id.clone(),
        FfiFolderPatch {
            parent_id: Some(cycle_target.id.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(cycle_err, Err(FfiError::InvalidInput { .. })));

    let self_cycle_err = ws.update_folder(
        root.id.clone(),
        FfiFolderPatch {
            parent_id: Some(root.id.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(self_cycle_err, Err(FfiError::InvalidInput { .. })));

    let conflict_parent_err = ws.update_folder(
        root.id.clone(),
        FfiFolderPatch {
            parent_id: Some(target_parent.id.clone()),
            clear_parent: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        conflict_parent_err,
        Err(FfiError::InvalidInput { .. })
    ));

    let conflict_icon_err = ws.update_folder(
        root.id.clone(),
        FfiFolderPatch {
            icon: Some("star".to_string()),
            clear_icon: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        conflict_icon_err,
        Err(FfiError::InvalidInput { .. })
    ));

    ws.create_item(
        FfiItemCreate {
            id: Some("plain-in-sub".to_string()),
            kind: FfiItemKind::Markdown,
            title: "Plain".to_string(),
            content_inline: Some("Unencrypted".to_string()),
            folder_id: Some(cycle_target.id.clone()),
            tag_names: vec![],
            pinned: false,
            encrypt: false,
        },
        "apple".to_string(),
    )
    .expect("create plain item");
    let vault_move_err = ws.update_folder(
        root.id.clone(),
        FfiFolderPatch {
            parent_id: Some(vault.id.clone()),
            ..Default::default()
        },
    );
    assert!(matches!(vault_move_err, Err(FfiError::InvalidInput { .. })));

    let tag_soft = ws
        .create_tag("soft-tag".to_string(), Some("#112233".to_string()))
        .expect("create soft tag");
    let tag_perm = ws
        .create_tag("perm-tag".to_string(), None)
        .expect("create perm tag");

    let sync_before_delete = ws.sync_now().expect("sync creates/updates");
    assert!(sync_before_delete.pushed_acked >= 8);

    ws.delete_tag(tag_soft.id.clone(), false)
        .expect("soft delete tag");
    assert!(
        !ws.list_tags(None, false)
            .expect("list active tags")
            .iter()
            .any(|t| t.id == tag_soft.id)
    );
    let soft_row = ws
        .list_tags(None, true)
        .expect("list all tags")
        .into_iter()
        .find(|t| t.id == tag_soft.id)
        .expect("soft-deleted tag still present");
    assert!(soft_row.deleted_at.is_some());

    ws.delete_tag(tag_perm.id.clone(), true)
        .expect("permanent delete tag");
    assert!(
        !ws.list_tags(None, true)
            .expect("list all tags after perm delete")
            .iter()
            .any(|t| t.id == tag_perm.id)
    );

    let missing_tag_err = ws.delete_tag("missing-tag".to_string(), false);
    assert!(matches!(missing_tag_err, Err(FfiError::NotFound { .. })));

    let sync_deletes = ws.sync_now().expect("sync tag deletes");
    assert_eq!(sync_deletes.pushed_acked, 2);
    assert_eq!(sync_deletes.outbox_pending, 0);

    {
        let g = server.state.lock().unwrap();
        let folder_upserts: Vec<&Value> = g
            .pushed_mutations
            .iter()
            .filter(|m| {
                m["entity_type"] == "folder" && m["entity_id"] == root.id && m["op"] == "upsert"
            })
            .collect();
        assert!(folder_upserts.len() >= 2);
        let latest_root = folder_upserts.last().unwrap();
        assert_eq!(latest_root["data"]["name"], "Engineering");
        assert_eq!(latest_root["data"]["sort_order"], 42);
        assert_eq!(latest_root["data"]["ai_index_policy"], "enabled");
        assert_eq!(latest_root["data"]["icon"], Value::Null);

        let tag_deletes: Vec<&Value> = g
            .pushed_mutations
            .iter()
            .filter(|m| m["entity_type"] == "tag" && m["op"] == "delete")
            .collect();
        assert_eq!(tag_deletes.len(), 2);
        assert!(
            tag_deletes.iter().any(
                |m| m["entity_id"] == tag_soft.id && !m["permanent"].as_bool().unwrap_or(false)
            )
        );
        assert!(
            tag_deletes
                .iter()
                .any(|m| m["entity_id"] == tag_perm.id && m["permanent"] == true)
        );
        assert!(
            g.tags
                .get(&tag_soft.id)
                .is_some_and(|t| !t["deleted_at"].is_null())
        );
        assert!(!g.tags.contains_key(&tag_perm.id));
    }

    let snapshot = ws.cold_start_snapshot(10).expect("cold start snapshot");
    let snap_root = snapshot
        .folders
        .iter()
        .find(|f| f.id == root.id)
        .expect("root in snapshot");
    assert_eq!(snap_root.ai_index_policy, FfiFolderAiPolicy::Enabled);

    server.shutdown();
}

#[test]
fn ffi_validate_keymap_overrides_json_accepts_valid_and_rejects_malformed() {
    let valid = r#"{
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [{ "keys": "Cmd+e" }],
        "global": [{ "keys": "Space f", "command": "nav.quick_open" }],
        "presets": {
            "default": { "bindings": [] },
            "vim": { "normal": [{ "keys": "j", "command": "vim.move_up" }] },
            "emacs": { "bindings": [{ "keys": "Ctrl+l", "command": "nav.toggle_sidebar" }] }
        }
    }"#;
    assert!(validate_keymap_overrides_json(valid.to_string()).is_ok());

    let malformed_json = "{not json";
    assert!(matches!(
        validate_keymap_overrides_json(malformed_json.to_string()),
        Err(FfiError::InvalidInput { .. })
    ));

    let unknown_command = r#"{ "global": [{ "keys": "Cmd+k", "command": "unknown.command" }] }"#;
    assert!(matches!(
        validate_keymap_overrides_json(unknown_command.to_string()),
        Err(FfiError::InvalidInput { .. })
    ));

    let bad_keys = r#"{ "global": [{ "keys": "Cmd+", "command": "nav.quick_open" }] }"#;
    assert!(matches!(
        validate_keymap_overrides_json(bad_keys.to_string()),
        Err(FfiError::InvalidInput { .. })
    ));

    let bad_version = r#"{ "version": 2 }"#;
    assert!(matches!(
        validate_keymap_overrides_json(bad_version.to_string()),
        Err(FfiError::InvalidInput { .. })
    ));

    let unknown_field = r#"{ "version": 1, "extra": true }"#;
    assert!(matches!(
        validate_keymap_overrides_json(unknown_field.to_string()),
        Err(FfiError::InvalidInput { .. })
    ));
}

#[test]
fn ffi_remote_keymap_overrides_require_local_approval_for_sensitive_commands() {
    let benign = r#"{
        "version": 1,
        "global": [{ "keys": "Ctrl+Alt+o", "command": "nav.quick_open" }]
    }"#;
    let malicious = r#"{
        "version": 1,
        "global": [
            { "keys": "a", "command": "editor.paste" },
            { "keys": "b", "command": "item.save" }
        ]
    }"#;
    let vim_repeat_last = r#"{
        "version": 1,
        "presets": {
            "vim": {
                "normal": [{ "keys": "a", "command": "vim.repeat_last" }]
            }
        }
    }"#;

    assert!(validate_remote_keymap_overrides_json(benign.to_string(), false).is_ok());
    assert_eq!(
        list_sensitive_remote_keymap_commands(benign.to_string()).expect("list benign"),
        Vec::<String>::new()
    );
    assert_eq!(
        list_sensitive_remote_keymap_commands(malicious.to_string()).expect("list malicious"),
        vec!["editor.paste".to_string(), "item.save".to_string()]
    );
    assert_eq!(
        list_sensitive_remote_keymap_commands(vim_repeat_last.to_string())
            .expect("list vim.repeat_last"),
        vec!["vim.repeat_last".to_string()]
    );
    assert!(matches!(
        validate_remote_keymap_overrides_json(malicious.to_string(), false),
        Err(FfiError::InvalidInput { message }) if message.contains("editor.paste")
    ));
    assert!(matches!(
        validate_remote_keymap_overrides_json(vim_repeat_last.to_string(), false),
        Err(FfiError::InvalidInput { message }) if message.contains("vim.repeat_last")
    ));
    assert!(validate_remote_keymap_overrides_json(malicious.to_string(), true).is_ok());

    let engine = FfiKeymapEngine::new(FfiKeymapMode::Default);
    engine
        .set_remote_overrides_json(benign.to_string(), false)
        .expect("benign remote overrides apply");
    assert!(matches!(
        engine.set_remote_overrides_json(malicious.to_string(), false),
        Err(FfiError::InvalidInput { message }) if message.contains("editor.paste")
    ));
    assert!(matches!(
        engine.set_remote_overrides_json(vim_repeat_last.to_string(), false),
        Err(FfiError::InvalidInput { message }) if message.contains("vim.repeat_last")
    ));
    let pass = engine
        .process_key(
            "a".to_string(),
            FfiKeyModifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
            },
        )
        .expect("process a");
    assert!(pass.commands.is_empty());
    assert!(!pass.consumed);

    engine
        .set_remote_overrides_json(malicious.to_string(), true)
        .expect("approved remote overrides apply");
    let pasted = engine
        .process_key(
            "a".to_string(),
            FfiKeyModifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: false,
            },
        )
        .expect("process approved a");
    assert_eq!(pasted.commands, vec!["editor.paste".to_string()]);
    assert!(pasted.consumed);
}

#[test]
fn ffi_offline_plaintext_moved_to_vault_scrubs_outbox_and_revisions_before_first_sync() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("offline-vault-move.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let server = FfiMockServer::start("vault-move-tok");

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("vault-move-tok".to_string()),
        device_id: None,
    })
    .expect("configure sync");
    ws.setup_vault("offline-move-pass".to_string())
        .expect("setup vault");

    let inbox = ws
        .create_folder("Inbox".to_string(), None, false)
        .expect("inbox");
    let vault = ws
        .create_folder("Vault".to_string(), None, true)
        .expect("vault");

    let peer = ws
        .create_item(
            FfiItemCreate {
                id: Some("plain-peer-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Plain Peer".to_string(),
                content_inline: Some("Links to [[offline-move-note]]".to_string()),
                folder_id: Some(inbox.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create peer");

    let created = ws
        .create_item(
            FfiItemCreate {
                id: Some("offline-move-note".to_string()),
                kind: FfiItemKind::Markdown,
                title: "OfflineSecretTitle99".to_string(),
                content_inline: Some("OfflineSecretBody99 [[plain-peer-1]]".to_string()),
                folder_id: Some(inbox.id.clone()),
                tag_names: vec!["tag-a".to_string()],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create offline note");
    assert_eq!(created.item.revision, 1);

    let edited = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: Some("OfflineSecretTitleV2".to_string()),
                content_inline: Some("OfflineSecretBodyV2 [[plain-peer-1]]".to_string()),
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
        .expect("edit offline note");
    assert_eq!(edited.item.revision, 2);

    let moved = ws
        .patch_item(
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
                base_revision: 2,
            },
            "apple".to_string(),
        )
        .expect("move offline note into vault");
    assert_eq!(moved.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(moved.item.title, "OfflineSecretTitleV2");
    assert_eq!(moved.item.revision, 1);

    let storage = Storage::open(&db_path).expect("reopen storage");
    let outbox_for_item: Vec<_> = storage
        .peek_outbox(50, i64::MAX)
        .expect("peek outbox")
        .into_iter()
        .filter(|m| m.entity_id.as_deref() == Some(created.item.id.as_str()))
        .collect();
    assert_eq!(outbox_for_item.len(), 1);
    assert_eq!(outbox_for_item[0].base_revision, None);
    let outbox_raw = serde_json::to_string(&outbox_for_item[0]).expect("serialize outbox");
    for secret in [
        "OfflineSecretTitle99",
        "OfflineSecretBody99",
        "OfflineSecretTitleV2",
        "OfflineSecretBodyV2",
    ] {
        assert!(
            !outbox_raw.contains(secret),
            "outbox leaked plaintext secret {secret}: {outbox_raw}"
        );
    }
    let outbox_data = outbox_for_item[0].data.as_ref().expect("outbox data");
    assert_eq!(outbox_data["encryption_mode"], "e2ee_v1");
    assert_eq!(outbox_data["title"], ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(
        outbox_data
            .get("extracted_text")
            .is_some_and(Value::is_null)
    );

    let raw_revs = storage
        .list_item_revisions(&created.item.id)
        .expect("list raw revisions");
    assert!(!raw_revs.is_empty());
    for rev in &raw_revs {
        assert_eq!(rev.encryption_mode, EncryptionMode::E2eeV1);
        assert_eq!(rev.title, ENCRYPTED_TITLE_PLACEHOLDER);
        assert!(rev.encryption_meta.is_some());
        let rev_raw = serde_json::to_string(rev).expect("serialize rev");
        for secret in [
            "OfflineSecretTitle99",
            "OfflineSecretBody99",
            "OfflineSecretTitleV2",
            "OfflineSecretBodyV2",
        ] {
            assert!(
                !rev_raw.contains(secret),
                "item_revisions leaked plaintext secret {secret}: {rev_raw}"
            );
        }
    }
    assert_eq!(
        storage
            .raw_fts_count_for_item(&created.item.id)
            .expect("fts count"),
        0
    );
    assert!(
        storage
            .get_outgoing_links(&created.item.id)
            .expect("outgoing links")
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
            .get_outgoing_links(&peer.item.id)
            .expect("peer outgoing")
            .is_empty()
    );

    ws.lock_vault();
    let locked_revs = ws
        .list_item_revisions(created.item.id.clone())
        .expect("locked revisions");
    let locked_revs_raw = format!("{locked_revs:?}");
    for secret in [
        "OfflineSecretTitle99",
        "OfflineSecretBody99",
        "OfflineSecretTitleV2",
        "OfflineSecretBodyV2",
    ] {
        assert!(!locked_revs_raw.contains(secret));
    }

    let push_report = ws.push_now().expect("push after vault move");
    assert_eq!(push_report.pushed_rejected, 0);
    {
        let g = server.state.lock().expect("mock state");
        let pushed_for_item: Vec<_> = g
            .pushed_mutations
            .iter()
            .filter(|m| m["entity_id"].as_str() == Some(created.item.id.as_str()))
            .collect();
        assert_eq!(pushed_for_item.len(), 1);
        let pushed_raw = serde_json::to_string(&pushed_for_item).expect("serialize pushed");
        for secret in [
            "OfflineSecretTitle99",
            "OfflineSecretBody99",
            "OfflineSecretTitleV2",
            "OfflineSecretBodyV2",
        ] {
            assert!(
                !pushed_raw.contains(secret),
                "pushed payload leaked plaintext secret {secret}: {pushed_raw}"
            );
        }
        assert_eq!(g.items[&created.item.id]["revision"], 1);
        assert_eq!(g.items[&created.item.id]["encryption_mode"], "e2ee_v1");
        let remote_revs = g.revisions.get(&created.item.id).expect("remote revisions");
        assert_eq!(remote_revs.len(), 1);
        assert_eq!(remote_revs[0]["encryption_mode"], "e2ee_v1");
    }

    assert!(
        ws.unlock_vault("offline-move-pass".to_string())
            .expect("unlock")
    );
    let follow_up = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: Some("UpdatedAfterSyncTitle".to_string()),
                content_inline: Some("UpdatedAfterSyncBody".to_string()),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: moved.item.revision,
            },
            "apple".to_string(),
        )
        .expect("follow-up edit");
    assert_eq!(follow_up.item.revision, 2);
    let follow_up_push = ws.push_now().expect("follow-up push");
    assert_eq!(follow_up_push.pushed_rejected, 0);
    assert_eq!(
        server.state.lock().expect("mock state").items[&created.item.id]["revision"],
        2
    );

    server.shutdown();
}

#[test]
fn ffi_synced_plaintext_moved_to_vault_scrubs_local_history_and_coalesces_offline_edits() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("synced-vault-move.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let server = FfiMockServer::start("vault-sync-tok");

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    ws.configure_sync(FfiSyncConfig {
        base_url: server.base_url.clone(),
        bearer_token: Some("vault-sync-tok".to_string()),
        device_id: None,
    })
    .expect("configure sync");
    let setup = ws
        .setup_vault("synced-move-pass".to_string())
        .expect("setup vault");

    let inbox = ws
        .create_folder("Inbox".to_string(), None, false)
        .expect("inbox");
    let vault = ws
        .create_folder("Vault".to_string(), None, true)
        .expect("vault");

    let created = ws
        .create_item(
            FfiItemCreate {
                id: Some("synced-move-note".to_string()),
                kind: FfiItemKind::Markdown,
                title: "SyncedSecretTitle11".to_string(),
                content_inline: Some("SyncedSecretBody11".to_string()),
                folder_id: Some(inbox.id.clone()),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create synced note");
    let storage = Storage::open(&db_path).expect("reopen storage");
    let created_mut_id = storage
        .peek_outbox(50, i64::MAX)
        .expect("peek before initial sync")
        .into_iter()
        .find(|m| m.entity_id.as_deref() == Some(created.item.id.as_str()))
        .expect("initial create mutation")
        .client_mutation_id;
    drop(storage);
    let initial_sync = ws.sync_now().expect("initial sync");
    assert_eq!(initial_sync.pushed_rejected, 0);

    let offline_edit = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: Some("OfflineDraftTitle22".to_string()),
                content_inline: Some("OfflineDraftBody22".to_string()),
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
        .expect("offline edit");
    assert_eq!(offline_edit.item.revision, 2);

    let pushed_count_before_move = server
        .state
        .lock()
        .expect("mock state")
        .pushed_mutations
        .len();

    let moved = ws
        .patch_item(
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
                base_revision: 2,
            },
            "apple".to_string(),
        )
        .expect("move synced note into vault");
    assert_eq!(moved.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(moved.item.revision, 2);
    assert_eq!(moved.item.title, "OfflineDraftTitle22");

    let storage = Storage::open(&db_path).expect("reopen storage");
    assert!(
        storage
            .get_outbox_entry(&created_mut_id)
            .expect("check initial acked entry")
            .is_none(),
        "acked plaintext outbox entry must be scrubbed on vault move"
    );
    let outbox_rows: Vec<_> = storage
        .peek_outbox(50, i64::MAX)
        .expect("peek outbox")
        .into_iter()
        .filter(|m| m.entity_id.as_deref() == Some(created.item.id.as_str()))
        .collect();
    assert_eq!(outbox_rows.len(), 1);
    assert_eq!(outbox_rows[0].status, typica_storage::OutboxStatus::Pending);
    assert_eq!(outbox_rows[0].base_revision, Some(1));
    let outbox_json = serde_json::to_string(&outbox_rows[0]).expect("serialize outbox");
    for secret in [
        "SyncedSecretTitle11",
        "SyncedSecretBody11",
        "OfflineDraftTitle22",
        "OfflineDraftBody22",
    ] {
        assert!(
            !outbox_json.contains(secret),
            "outbox leaked plaintext secret {secret}: {outbox_json}"
        );
    }
    let parsed_outbox = outbox_rows[0].data.as_ref().expect("outbox data");
    assert!(
        parsed_outbox
            .get("extracted_text")
            .is_some_and(Value::is_null)
    );

    let raw_revs = storage
        .list_item_revisions(&created.item.id)
        .expect("list revisions");
    assert_eq!(raw_revs.len(), 2);
    for rev in &raw_revs {
        assert_eq!(rev.encryption_mode, EncryptionMode::E2eeV1);
        assert_eq!(rev.title, ENCRYPTED_TITLE_PLACEHOLDER);
        assert!(rev.encryption_meta.is_some());
        let rev_raw = serde_json::to_string(rev).expect("serialize rev");
        for secret in [
            "SyncedSecretTitle11",
            "SyncedSecretBody11",
            "OfflineDraftTitle22",
            "OfflineDraftBody22",
        ] {
            assert!(
                !rev_raw.contains(secret),
                "item_revisions leaked plaintext secret {secret}: {rev_raw}"
            );
        }
    }

    let vmk = typica_crypto::derive_vault_master_key("synced-move-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");
    storage
        .verify_vault_rekeyable(&vmk)
        .expect("re-encrypted local revisions must remain rekeyable");

    ws.lock_vault();
    let locked_revs = ws
        .list_item_revisions(created.item.id.clone())
        .expect("locked revisions");
    let locked_raw = format!("{locked_revs:?}");
    for secret in [
        "SyncedSecretTitle11",
        "SyncedSecretBody11",
        "OfflineDraftTitle22",
        "OfflineDraftBody22",
    ] {
        assert!(!locked_raw.contains(secret));
    }

    let sync_after_move = ws.sync_now().expect("sync after move");
    assert_eq!(sync_after_move.pushed_rejected, 0);
    {
        let g = server.state.lock().expect("mock state");
        let new_pushes: Vec<_> = g.pushed_mutations[pushed_count_before_move..]
            .iter()
            .filter(|m| m["entity_id"].as_str() == Some(created.item.id.as_str()))
            .collect();
        assert_eq!(new_pushes.len(), 1);
        assert_eq!(new_pushes[0]["base_revision"], 1);
        assert_eq!(new_pushes[0]["data"]["encryption_mode"], "e2ee_v1");
        assert!(
            new_pushes[0]["data"]
                .get("extracted_text")
                .is_some_and(Value::is_null)
        );
        let new_push_raw = serde_json::to_string(&new_pushes).expect("serialize new push");
        for secret in [
            "SyncedSecretTitle11",
            "SyncedSecretBody11",
            "OfflineDraftTitle22",
            "OfflineDraftBody22",
        ] {
            assert!(!new_push_raw.contains(secret));
        }
        assert_eq!(g.items[&created.item.id]["revision"], 2);
        assert_eq!(g.items[&created.item.id]["encryption_mode"], "e2ee_v1");
    }

    assert!(
        ws.unlock_vault("synced-move-pass".to_string())
            .expect("unlock")
    );
    let restored = ws
        .restore_item_revision(created.item.id.clone(), 1, "apple".to_string())
        .expect("restore rev 1");
    assert_eq!(restored.item.encryption_mode, FfiEncryptionMode::E2eeV1);
    assert_eq!(restored.item.title, "SyncedSecretTitle11");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("SyncedSecretBody11")
    );

    let direct_note = ws
        .create_item(
            FfiItemCreate {
                id: Some("synced-direct-note".to_string()),
                kind: FfiItemKind::Markdown,
                title: "DirectSyncedTitle33".to_string(),
                content_inline: Some("DirectSyncedBody33".to_string()),
                folder_id: Some(inbox.id),
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create direct note");
    let _ = ws.sync_now().expect("sync direct note");
    let moved_direct = ws
        .patch_item(
            direct_note.item.id.clone(),
            FfiItemPatch {
                title: None,
                content_inline: None,
                clear_content: false,
                folder_id: Some(vault.id),
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: 1,
            },
            "apple".to_string(),
        )
        .expect("move direct note");
    assert_eq!(moved_direct.item.revision, 2);
    let direct_rev_rows = storage
        .list_item_revisions(&direct_note.item.id)
        .expect("direct revisions");
    assert_eq!(direct_rev_rows.len(), 2);
    for rev in direct_rev_rows {
        assert_eq!(rev.encryption_mode, EncryptionMode::E2eeV1);
        let rev_raw = serde_json::to_string(&rev).expect("serialize direct rev");
        assert!(!rev_raw.contains("DirectSyncedTitle33"));
        assert!(!rev_raw.contains("DirectSyncedBody33"));
    }
    let sync_direct = ws.sync_now().expect("sync direct vault move");
    assert_eq!(sync_direct.pushed_rejected, 0);
    assert_eq!(
        server.state.lock().expect("mock state").items[&direct_note.item.id]["revision"],
        2
    );

    server.shutdown();
}

#[test]
fn verify_local_revision_matches_item_checks_e2ee_decrypted_content_and_rejects_same_rev_conflict()
{
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("verify-rev.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir, 8 * 1024 * 1024).expect("open workspace");
    let setup = ws
        .setup_vault("verify-rev-pass".to_string())
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("verify-rev-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let created = ws
        .create_item(
            FfiItemCreate {
                id: Some("e2ee-verify-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Initial Secret".to_string(),
                content_inline: Some("Initial body".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: true,
            },
            "android".to_string(),
        )
        .expect("create e2ee item");
    let updated = ws
        .patch_item(
            created.item.id.clone(),
            FfiItemPatch {
                title: Some("Local Secret V2".to_string()),
                content_inline: Some("Local secret body V2".to_string()),
                clear_content: false,
                folder_id: None,
                clear_folder: false,
                pinned: None,
                archived: None,
                tag_names: None,
                base_revision: created.item.revision,
            },
            "android".to_string(),
        )
        .expect("update e2ee item");
    assert_eq!(updated.item.revision, 2);

    ws.delete_item(created.item.id.clone(), false, "android".to_string())
        .expect("trash e2ee item");

    assert!(
        ws.verify_local_revision_matches_item(created.item.id.clone(), 3)
            .expect("verify matching unlocked e2ee rev")
    );
    assert!(
        !ws.verify_local_revision_matches_item(created.item.id.clone(), 2)
            .expect("verify older e2ee rev")
    );
    assert!(
        !ws.verify_local_revision_matches_item(created.item.id.clone(), 99)
            .expect("verify missing e2ee rev")
    );

    ws.lock_vault();
    let locked_err = ws
        .verify_local_revision_matches_item(created.item.id.clone(), 3)
        .expect_err("locked vault must reject verification");
    assert!(matches!(locked_err, FfiError::VaultLocked { .. }));

    assert!(
        ws.unlock_vault("verify-rev-pass".to_string())
            .expect("unlock vault")
    );
    let restored = ws
        .restore_item_revision(created.item.id.clone(), 3, "android".to_string())
        .expect("restore matching unlocked e2ee item");
    assert!(restored.item.deleted_at.is_none());
    assert_eq!(restored.item.title, "Local Secret V2");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Local secret body V2")
    );
    assert_eq!(restored.item.revision, 4);
    assert!(
        ws.verify_local_revision_matches_item(created.item.id.clone(), 4)
            .expect("verify restored rev")
    );

    let storage = Storage::open(&db_path).expect("reopen storage");
    let mut conflicting_detail = storage
        .get_item_detail(&created.item.id)
        .expect("load detail")
        .expect("detail exists");
    let enc_conflict = encrypt_inline_item(
        &vmk,
        "vk_1",
        &created.item.id,
        "Remote Conflict Title",
        Some("Remote conflict body"),
    )
    .expect("encrypt conflict payload");
    conflicting_detail.item.title = ENCRYPTED_TITLE_PLACEHOLDER.to_string();
    conflicting_detail.item.content_inline = enc_conflict.content_inline;
    conflicting_detail.item.encryption_meta = Some(
        serde_json::to_value(enc_conflict.encryption_meta).expect("serialize encryption meta"),
    );
    conflicting_detail.item.deleted_at = Some(1_800_000_000_500);
    storage
        .upsert_item(&conflicting_detail.item, &[], &[])
        .expect("overwrite item at same revision");

    assert!(
        !ws.verify_local_revision_matches_item(created.item.id.clone(), 4)
            .expect("same-revision e2ee conflict must return false")
    );

    let plain = ws
        .create_item(
            FfiItemCreate {
                id: Some("plain-verify-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Plain Title".to_string(),
                content_inline: Some("Plain body".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "android".to_string(),
        )
        .expect("create plain item");
    assert!(
        ws.verify_local_revision_matches_item(plain.item.id.clone(), 1)
            .expect("verify matching plain rev")
    );

    let mut plain_detail = storage
        .get_item_detail(&plain.item.id)
        .expect("load plain detail")
        .expect("plain detail exists");
    plain_detail.item.kind = ItemKind::Plaintext;
    storage
        .upsert_item(&plain_detail.item, &[], &[])
        .expect("change kind at same revision");
    assert!(
        !ws.verify_local_revision_matches_item(plain.item.id.clone(), 1)
            .expect("mismatched kind must return false")
    );

    let mut plain_blob = storage
        .get_item_detail(&plain.item.id)
        .expect("load plain detail")
        .expect("plain detail exists");
    plain_blob.item.kind = ItemKind::Markdown;
    let sha = ws
        .register_local_blob("text/plain".to_string(), b"blob payload".to_vec(), false)
        .expect("register blob");
    plain_blob.item.blob_sha256 = Some(sha);
    storage
        .upsert_item(&plain_blob.item, &[], &[])
        .expect("change blob_sha256 at same revision");
    assert!(
        !ws.verify_local_revision_matches_item(plain.item.id.clone(), 1)
            .expect("mismatched blob_sha256 must return false")
    );
    let mut plain_mode = storage
        .get_item_detail(&plain.item.id)
        .expect("load plain detail")
        .expect("plain detail exists");
    plain_mode.item.blob_sha256 = None;
    plain_mode.item.encryption_mode = EncryptionMode::E2eeV1;
    storage
        .upsert_item(&plain_mode.item, &[], &[])
        .expect("change encryption_mode at same revision");
    assert!(
        !ws.verify_local_revision_matches_item(plain.item.id.clone(), 1)
            .expect("mismatched encryption_mode must return false")
    );
    let mut plain_restored = storage
        .get_item_detail(&plain.item.id)
        .expect("load plain detail")
        .expect("plain detail exists");
    plain_restored.item.encryption_mode = EncryptionMode::None;
    plain_restored.item.content_inline = Some("Different plain body".to_string());
    storage
        .upsert_item(&plain_restored.item, &[], &[])
        .expect("change content at same revision");
    assert!(
        !ws.verify_local_revision_matches_item(plain.item.id.clone(), 1)
            .expect("mismatched plain content must return false")
    );

    let vault_folder = ws
        .create_folder("Secret Vault".to_string(), None, true)
        .expect("create vault folder");
    let vault_plain = ws
        .create_item(
            FfiItemCreate {
                id: Some("vault-plain-verify".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Vault Item".to_string(),
                content_inline: Some("Body".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "android".to_string(),
        )
        .expect("create plain item for vault folder");
    let mut moved_plain = storage
        .get_item_detail(&vault_plain.item.id)
        .expect("load detail")
        .expect("exists");
    moved_plain.item.folder_id = Some(vault_folder.id);
    storage
        .upsert_item(&moved_plain.item, &[], &[])
        .expect("place plain item in vault folder");
    ws.lock_vault();
    let vault_folder_err = ws
        .verify_local_revision_matches_item(vault_plain.item.id, 1)
        .expect_err("vault folder item must require unlocked vault");
    assert!(matches!(vault_folder_err, FfiError::VaultLocked { .. }));
}

#[test]
fn ffi_export_item_markdown_raw_json_and_sanitization() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("export.db").to_string_lossy().to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
        .expect("open workspace");

    let folder = ws
        .create_folder("Specs".to_string(), None, false)
        .expect("create folder");

    let note = ws
        .create_item(
            FfiItemCreate {
                id: Some("exp-note-12345678".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Design: Doc / v1.2".to_string(),
                content_inline: Some("# Heading\nBody line".to_string()),
                folder_id: Some(folder.id.clone()),
                tag_names: vec!["rust".to_string(), "ffi".to_string()],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create note");

    let md_export: FfiExportedItem = ws
        .export_item(note.item.id.clone(), FfiExportFormat::Markdown)
        .expect("export markdown");
    assert_eq!(md_export.filename, "Design-Doc-v1.2.md");
    assert_eq!(md_export.mime_type, "text/markdown");
    let md_text = String::from_utf8(md_export.bytes.clone()).expect("utf8 markdown");
    assert_eq!(md_export.text_preview.as_deref(), Some(md_text.as_str()));
    assert!(md_text.starts_with("---\n"));
    assert!(md_text.contains("id: \"exp-note-12345678\"\n"));
    assert!(md_text.contains("title: \"Design: Doc / v1.2\"\n"));
    assert!(md_text.contains("kind: \"markdown\"\n"));
    assert!(md_text.contains("tags: [\"ffi\",\"rust\"]\n"));
    assert!(md_text.contains(&format!("created_at: {}\n", note.item.created_at)));
    assert!(md_text.contains(&format!("updated_at: {}\n", note.item.updated_at)));
    assert!(md_text.contains("\n---\n\n# Heading\nBody line"));

    let raw_text_export = ws
        .export_item(note.item.id.clone(), FfiExportFormat::Raw)
        .expect("export raw text");
    assert_eq!(raw_text_export.filename, "Design-Doc-v1.2.md");
    assert_eq!(raw_text_export.mime_type, "text/markdown");
    assert_eq!(raw_text_export.bytes, b"# Heading\nBody line");
    assert_eq!(
        raw_text_export.text_preview.as_deref(),
        Some("# Heading\nBody line")
    );

    let json_export = ws
        .export_item(note.item.id.clone(), FfiExportFormat::Json)
        .expect("export json");
    assert_eq!(json_export.filename, "Design-Doc-v1.2.json");
    assert_eq!(json_export.mime_type, "application/json");
    let json_str = String::from_utf8(json_export.bytes.clone()).expect("utf8 json");
    assert_eq!(json_export.text_preview.as_deref(), Some(json_str.as_str()));
    let json_val: Value = serde_json::from_str(&json_str).expect("parse exported json");
    assert_eq!(json_val["id"], "exp-note-12345678");
    assert_eq!(json_val["kind"], "markdown");
    assert_eq!(json_val["mime_type"], "text/markdown");
    assert_eq!(json_val["title"], "Design: Doc / v1.2");
    assert_eq!(json_val["content_inline"], "# Heading\nBody line");
    assert!(json_val["blob_sha256"].is_null());
    assert_eq!(json_val["folder_id"], folder.id);
    assert_eq!(json_val["tags"], json!(["ffi", "rust"]));
    assert_eq!(json_val["revision"], 1);
    assert_eq!(json_val["created_at"], note.item.created_at);
    assert_eq!(json_val["updated_at"], note.item.updated_at);

    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\xff\xfe".to_vec();
    let png_sha = ws
        .register_local_blob("image/png".to_string(), png_bytes.clone(), false)
        .expect("register png blob");
    let img = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("exp-img-999".to_string()),
                kind: FfiItemKind::Image,
                title: "Diagram Shot".to_string(),
                content_inline: None,
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            Some(png_sha.clone()),
            Some("image/png".to_string()),
            "apple".to_string(),
        )
        .expect("create image item");

    let raw_img = ws
        .export_item(img.item.id.clone(), FfiExportFormat::Raw)
        .expect("export raw image");
    assert_eq!(raw_img.filename, "Diagram-Shot.png");
    assert_eq!(raw_img.mime_type, "image/png");
    assert_eq!(raw_img.bytes, png_bytes);
    assert!(raw_img.text_preview.is_none());

    let md_img = ws
        .export_item(img.item.id.clone(), FfiExportFormat::Markdown)
        .expect("export markdown image");
    assert_eq!(md_img.filename, "Diagram-Shot.md");
    assert_eq!(md_img.mime_type, "text/markdown");
    let md_img_text = String::from_utf8(md_img.bytes).expect("utf8 md img");
    assert!(md_img_text.contains(&format!("blob://{png_sha}")));

    let text_blob = "Cached UTF-8 log line 1\nline 2".to_string();
    let text_sha = ws
        .register_local_blob(
            "text/plain".to_string(),
            text_blob.as_bytes().to_vec(),
            false,
        )
        .expect("register text blob");
    let big_txt = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("exp-txt-blob".to_string()),
                kind: FfiItemKind::Plaintext,
                title: "Large Log".to_string(),
                content_inline: None,
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            Some(text_sha.clone()),
            Some("text/plain".to_string()),
            "apple".to_string(),
        )
        .expect("create text blob item");

    let raw_txt_blob = ws
        .export_item(big_txt.item.id.clone(), FfiExportFormat::Raw)
        .expect("export raw cached text blob");
    assert_eq!(raw_txt_blob.filename, "Large-Log.txt");
    assert_eq!(raw_txt_blob.mime_type, "text/plain");
    assert_eq!(raw_txt_blob.bytes, text_blob.as_bytes());
    assert_eq!(
        raw_txt_blob.text_preview.as_deref(),
        Some(text_blob.as_str())
    );

    let md_txt_blob = ws
        .export_item(big_txt.item.id.clone(), FfiExportFormat::Markdown)
        .expect("export markdown cached text blob");
    let md_txt_str = String::from_utf8(md_txt_blob.bytes).expect("utf8");
    assert!(md_txt_str.contains(&text_blob));

    let json_txt_blob = ws
        .export_item(big_txt.item.id.clone(), FfiExportFormat::Json)
        .expect("export json cached text blob");
    let json_txt_val: Value =
        serde_json::from_slice(&json_txt_blob.bytes).expect("parse json text blob");
    assert_eq!(json_txt_val["content_inline"], text_blob);
    assert_eq!(json_txt_val["blob_sha256"], text_sha);

    let traversal = ws
        .create_item(
            FfiItemCreate {
                id: Some("abcdef123456".to_string()),
                kind: FfiItemKind::Plaintext,
                title: "../../etc/passwd".to_string(),
                content_inline: Some("safe".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create traversal item");
    let trav_exp = ws
        .export_item(traversal.item.id, FfiExportFormat::Raw)
        .expect("export traversal item");
    assert!(!trav_exp.filename.contains('/'));
    assert!(!trav_exp.filename.contains('\\'));
    assert!(!trav_exp.filename.contains(".."));
    assert!(trav_exp.filename.ends_with(".txt"));

    let empty_title = ws
        .create_item(
            FfiItemCreate {
                id: Some("1234567890abcd".to_string()),
                kind: FfiItemKind::Markdown,
                title: "../../..".to_string(),
                content_inline: Some("fallback".to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            "apple".to_string(),
        )
        .expect("create empty-sanitized title item");
    let fallback_exp = ws
        .export_item(empty_title.item.id, FfiExportFormat::Markdown)
        .expect("export fallback item");
    assert_eq!(fallback_exp.filename, "item-12345678.md");

    let missing_blob_bytes = b"not-cached-anywhere".to_vec();
    let missing_blob_sha = ws
        .register_local_blob("application/pdf".to_string(), missing_blob_bytes, false)
        .expect("register blob meta");
    let uncached = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("uncached-blob-item".to_string()),
                kind: FfiItemKind::File,
                title: "Uncached".to_string(),
                content_inline: None,
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            Some(missing_blob_sha.clone()),
            Some("application/pdf".to_string()),
            "apple".to_string(),
        )
        .expect("create uncached blob item");
    std::fs::remove_dir_all(&blobs_dir).expect("clear blobs dir");
    std::fs::create_dir_all(&blobs_dir).expect("recreate blobs dir");
    let missing_blob_err = ws
        .export_item(uncached.item.id, FfiExportFormat::Raw)
        .expect_err("raw export without cached blob must fail");
    assert!(matches!(missing_blob_err, FfiError::NotFound { .. }));

    let missing_err = ws
        .export_item("non-existent-item".to_string(), FfiExportFormat::Markdown)
        .expect_err("missing item must return NotFound");
    assert!(matches!(missing_err, FfiError::NotFound { .. }));

    ws.delete_item(note.item.id.clone(), false, "apple".to_string())
        .expect("soft delete");
    let deleted_err = ws
        .export_item(note.item.id, FfiExportFormat::Raw)
        .expect_err("soft-deleted item must return NotFound");
    assert!(matches!(deleted_err, FfiError::NotFound { .. }));
}

#[test]
fn ffi_export_item_e2ee_vault_lock_and_unlocked_export() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("vault-export.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws = TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024)
        .expect("open workspace");

    ws.setup_vault("vault-pass-export".to_string())
        .expect("setup vault");
    let vault_folder = ws
        .create_folder("Private".to_string(), None, true)
        .expect("create vault folder");

    let e2ee_note = ws
        .create_item(
            FfiItemCreate {
                id: Some("e2ee-export-1".to_string()),
                kind: FfiItemKind::Markdown,
                title: "Secret Note".to_string(),
                content_inline: Some("TopSecretBody99".to_string()),
                folder_id: Some(vault_folder.id.clone()),
                tag_names: vec!["secret".to_string()],
                pinned: false,
                encrypt: true,
            },
            "apple".to_string(),
        )
        .expect("create e2ee note");

    drop(ws);

    let storage = Storage::open(&db_path).expect("open storage");
    let salt = storage
        .get_sync_state("vault_kdf_salt")
        .expect("get salt")
        .expect("salt present");
    let vmk = typica_crypto::derive_vault_master_key("vault-pass-export", &salt).expect("vmk");
    let blob_plain = b"EncryptedBlobSecretPayload".to_vec();
    let blob_id = "e2ee-blob-export-1";
    let enc_title =
        encrypt_inline_item(&vmk, "vk_1", blob_id, "Secret Binary", None).expect("encrypt title");
    let enc_meta = enc_title.encryption_meta;
    let dek = unwrap_dek(&vmk, &enc_meta.wrapped_dek, blob_id).expect("unwrap dek");
    let enc_blob = encrypt_item_blob(&dek, blob_id, &blob_plain).expect("encrypt blob");
    let enc_sha = hex::encode(Sha256::digest(&enc_blob));
    let cache = BlobCache::new(&blobs_dir, 8 * 1024 * 1024).expect("cache");
    cache
        .put(&storage, Some(&enc_sha), &enc_blob, false, 1000)
        .expect("cache enc blob");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: enc_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&enc_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: enc_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1000,
        })
        .expect("upsert blob meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(blob_id.to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(enc_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_meta).expect("meta json")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "apple",
            1000,
        )
        .expect("create e2ee blob item");

    storage
        .create_item(
            ItemCreate {
                id: Some("vault-folder-unencrypted-row".to_string()),
                kind: ItemKind::Plaintext,
                title: Some("Vault Folder Row".to_string()),
                content_inline: Some("VaultFolderBody".to_string()),
                blob_sha256: None,
                mime_type: Some("text/plain".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(vault_folder.id),
                encryption_mode: EncryptionMode::None,
                encryption_meta: None,
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "apple",
            1000,
        )
        .expect("create vault folder plain item");
    drop(storage);

    let ws_reopened =
        TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("reopen workspace");
    assert!(!ws_reopened.is_vault_unlocked());

    for format in [
        FfiExportFormat::Markdown,
        FfiExportFormat::Raw,
        FfiExportFormat::Json,
    ] {
        let locked_err = ws_reopened
            .export_item(e2ee_note.item.id.clone(), format)
            .expect_err("locked vault must reject E2EE export");
        assert!(matches!(locked_err, FfiError::VaultLocked { .. }));
    }

    let vault_folder_locked = ws_reopened
        .export_item(
            "vault-folder-unencrypted-row".to_string(),
            FfiExportFormat::Raw,
        )
        .expect_err("locked vault must reject vault folder item export");
    assert!(matches!(vault_folder_locked, FfiError::VaultLocked { .. }));

    assert!(
        ws_reopened
            .unlock_vault("vault-pass-export".to_string())
            .expect("unlock vault")
    );

    let md_unlocked = ws_reopened
        .export_item(e2ee_note.item.id.clone(), FfiExportFormat::Markdown)
        .expect("unlocked e2ee markdown export");
    assert_eq!(md_unlocked.filename, "Secret-Note.md");
    let md_str = String::from_utf8(md_unlocked.bytes).expect("utf8");
    assert!(md_str.contains("title: \"Secret Note\"\n"));
    assert!(md_str.contains("TopSecretBody99"));
    assert!(!md_str.contains(ENCRYPTED_TITLE_PLACEHOLDER));

    let raw_unlocked = ws_reopened
        .export_item(e2ee_note.item.id.clone(), FfiExportFormat::Raw)
        .expect("unlocked e2ee raw export");
    assert_eq!(raw_unlocked.filename, "Secret-Note.md");
    assert_eq!(raw_unlocked.bytes, b"TopSecretBody99");
    assert_eq!(
        raw_unlocked.text_preview.as_deref(),
        Some("TopSecretBody99")
    );

    let json_unlocked = ws_reopened
        .export_item(e2ee_note.item.id, FfiExportFormat::Json)
        .expect("unlocked e2ee json export");
    let json_val: Value = serde_json::from_slice(&json_unlocked.bytes).expect("parse json");
    assert_eq!(json_val["title"], "Secret Note");
    assert_eq!(json_val["content_inline"], "TopSecretBody99");
    assert_eq!(json_val["tags"], json!(["secret"]));

    let blob_unlocked = ws_reopened
        .export_item(blob_id.to_string(), FfiExportFormat::Raw)
        .expect("unlocked e2ee blob export");
    assert_eq!(blob_unlocked.filename, "Secret-Binary.bin");
    assert_eq!(blob_unlocked.bytes, blob_plain);
    assert!(blob_unlocked.text_preview.is_none());
}

#[test]
fn ffi_export_item_prefers_blob_over_attachment_sidecar_inline() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("sidecar-export.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let ws =
        TypicaWorkspace::open(db_path, blobs_dir.clone(), 8 * 1024 * 1024).expect("open workspace");

    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x10\x20\x30".to_vec();
    let png_sha = ws
        .register_local_blob("image/png".to_string(), png_bytes.clone(), false)
        .expect("register png blob");
    let img_sidecar = "{\"filename\":\"diagram.png\",\"mime_type\":\"image/png\"}";
    let img = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("sidecar-img-1".to_string()),
                kind: FfiItemKind::Image,
                title: "Diagram Sidecar".to_string(),
                content_inline: Some(img_sidecar.to_string()),
                folder_id: None,
                tag_names: vec!["media".to_string()],
                pinned: false,
                encrypt: false,
            },
            Some(png_sha.clone()),
            Some("image/png".to_string()),
            "share_extension".to_string(),
        )
        .expect("create sidecar image");

    let raw_img = ws
        .export_item(img.item.id.clone(), FfiExportFormat::Raw)
        .expect("raw export image with sidecar");
    assert_eq!(raw_img.filename, "Diagram-Sidecar.png");
    assert_eq!(raw_img.mime_type, "image/png");
    assert_eq!(raw_img.bytes, png_bytes);
    assert!(raw_img.text_preview.is_none());

    let md_img = ws
        .export_item(img.item.id.clone(), FfiExportFormat::Markdown)
        .expect("markdown export image with sidecar");
    assert_eq!(md_img.filename, "Diagram-Sidecar.md");
    assert_eq!(md_img.mime_type, "text/markdown");
    let md_img_text = String::from_utf8(md_img.bytes).expect("utf8 md img");
    assert!(md_img_text.contains(&format!("![Diagram Sidecar](blob://{png_sha})")));
    assert!(!md_img_text.contains("diagram.png"));

    let json_img = ws
        .export_item(img.item.id.clone(), FfiExportFormat::Json)
        .expect("json export image with sidecar");
    let json_img_val: Value = serde_json::from_slice(&json_img.bytes).expect("parse json img");
    assert_eq!(json_img_val["content_inline"], img_sidecar);
    assert_eq!(json_img_val["blob_sha256"], png_sha);

    let pdf_bytes = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n".to_vec();
    let pdf_sha = ws
        .register_local_blob("application/pdf".to_string(), pdf_bytes.clone(), false)
        .expect("register pdf blob");
    let pdf_sidecar = "{\"filename\":\"spec.pdf\"}";
    let file_item = ws
        .create_item_with_blob(
            FfiItemCreate {
                id: Some("sidecar-file-1".to_string()),
                kind: FfiItemKind::File,
                title: "Spec PDF".to_string(),
                content_inline: Some(pdf_sidecar.to_string()),
                folder_id: None,
                tag_names: vec![],
                pinned: false,
                encrypt: false,
            },
            Some(pdf_sha.clone()),
            Some("application/pdf".to_string()),
            "share_extension".to_string(),
        )
        .expect("create sidecar file");

    let raw_file = ws
        .export_item(file_item.item.id.clone(), FfiExportFormat::Raw)
        .expect("raw export file with sidecar");
    assert_eq!(raw_file.filename, "Spec-PDF.pdf");
    assert_eq!(raw_file.mime_type, "application/pdf");
    assert_eq!(raw_file.bytes, pdf_bytes);
    assert!(raw_file.text_preview.is_none());

    let md_file = ws
        .export_item(file_item.item.id.clone(), FfiExportFormat::Markdown)
        .expect("markdown export file with sidecar");
    let md_file_text = String::from_utf8(md_file.bytes).expect("utf8 md file");
    assert!(md_file_text.contains(&format!("[blob:{pdf_sha}](blob://{pdf_sha})")));
    assert!(!md_file_text.contains("spec.pdf"));

    std::fs::remove_dir_all(&blobs_dir).expect("clear blobs dir");
    std::fs::create_dir_all(&blobs_dir).expect("recreate blobs dir");
    let missing_err = ws
        .export_item(img.item.id, FfiExportFormat::Raw)
        .expect_err("missing cached blob must fail instead of exporting sidecar");
    assert!(matches!(missing_err, FfiError::NotFound { .. }));
}

#[test]
fn ffi_export_item_decrypts_unlocked_e2ee_conflict_copy_blobs() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir
        .path()
        .join("conflict-blob-export.db")
        .to_string_lossy()
        .to_string();
    let blobs_dir = dir.path().join("blobs").to_string_lossy().to_string();
    let passphrase = "vault-conflict-blob-pass";

    let ws =
        TypicaWorkspace::open(db_path.clone(), blobs_dir.clone(), 8 * 1024 * 1024).expect("open");
    let setup = ws.setup_vault(passphrase.to_string()).expect("setup vault");
    let vault_folder = ws
        .create_folder("Private".to_string(), None, true)
        .expect("create vault folder");
    let other_folder = ws
        .create_folder("Other".to_string(), None, true)
        .expect("create other vault folder");
    drop(ws);

    let vmk = typica_crypto::derive_vault_master_key(passphrase, &setup.vault_kdf_salt)
        .expect("derive vmk");
    let storage = Storage::open(&db_path).expect("open storage");
    let cache = BlobCache::new(&blobs_dir, 8 * 1024 * 1024).expect("cache");

    let bin_plain = b"\x00\x01ConflictBinaryPayload99\xff".to_vec();
    let orig_bin_id = "orig-e2ee-blob-1";
    let orig_bin_enc = encrypt_inline_item(&vmk, "vk_1", orig_bin_id, "Original Binary", None)
        .expect("encrypt orig bin");
    let orig_bin_dek = unwrap_dek(&vmk, &orig_bin_enc.encryption_meta.wrapped_dek, orig_bin_id)
        .expect("unwrap orig bin dek");
    let orig_bin_blob =
        encrypt_item_blob(&orig_bin_dek, orig_bin_id, b"original-bin").expect("enc orig bin blob");
    let orig_bin_sha = hex::encode(Sha256::digest(&orig_bin_blob));
    cache
        .put(&storage, Some(&orig_bin_sha), &orig_bin_blob, false, 1000)
        .expect("cache orig bin");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: orig_bin_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&orig_bin_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: orig_bin_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1000,
        })
        .expect("upsert orig bin meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(orig_bin_id.to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(orig_bin_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&orig_bin_enc.encryption_meta).expect("meta"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1000,
        )
        .expect("create orig bin item");

    let conflict_bin_enc = encrypt_inline_item(&vmk, "vk_1", orig_bin_id, "Conflict Binary", None)
        .expect("encrypt conflict bin");
    let conflict_bin_dek = unwrap_dek(
        &vmk,
        &conflict_bin_enc.encryption_meta.wrapped_dek,
        orig_bin_id,
    )
    .expect("unwrap conflict bin dek");
    let conflict_bin_blob =
        encrypt_item_blob(&conflict_bin_dek, orig_bin_id, &bin_plain).expect("enc conflict bin");
    let conflict_bin_sha = hex::encode(Sha256::digest(&conflict_bin_blob));
    cache
        .put(
            &storage,
            Some(&conflict_bin_sha),
            &conflict_bin_blob,
            false,
            1001,
        )
        .expect("cache conflict bin");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: conflict_bin_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&conflict_bin_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: conflict_bin_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1001,
        })
        .expect("upsert conflict bin meta");
    let mut conflict_bin_meta = conflict_bin_enc.encryption_meta.clone();
    conflict_bin_meta.source_item_id = Some(orig_bin_id.to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("conflict-e2ee-blob-1".to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_bin_sha.clone()),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: Some(json!({ "conflict_of": orig_bin_id })),
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_bin_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1001,
        )
        .expect("create conflict bin item");

    storage
        .create_item(
            ItemCreate {
                id: Some("conflict-spoof-blob-1".to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_bin_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: Some(json!({ "conflict_of": orig_bin_id })),
                extracted_text: None,
                folder_id: Some(other_folder.id),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_bin_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1002,
        )
        .expect("create spoof conflict bin item");

    let text_plain = b"ConflictMarkdownBlobBody42";
    let orig_text_id = "orig-e2ee-text-blob-1";
    let orig_text_enc = encrypt_inline_item(&vmk, "vk_1", orig_text_id, "Original Markdown", None)
        .expect("encrypt orig text");
    let orig_text_dek = unwrap_dek(
        &vmk,
        &orig_text_enc.encryption_meta.wrapped_dek,
        orig_text_id,
    )
    .expect("unwrap orig text dek");
    let orig_text_blob =
        encrypt_item_blob(&orig_text_dek, orig_text_id, b"original-md").expect("enc orig text");
    let orig_text_sha = hex::encode(Sha256::digest(&orig_text_blob));
    cache
        .put(&storage, Some(&orig_text_sha), &orig_text_blob, false, 1003)
        .expect("cache orig text");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: orig_text_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&orig_text_sha).expect("r2 key"),
            mime_type: "text/markdown".to_string(),
            byte_size: orig_text_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1003,
        })
        .expect("upsert orig text meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(orig_text_id.to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(orig_text_sha),
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&orig_text_enc.encryption_meta).expect("meta"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1003,
        )
        .expect("create orig text item");

    let conflict_text_enc =
        encrypt_inline_item(&vmk, "vk_1", orig_text_id, "Conflict Markdown", None)
            .expect("encrypt conflict text");
    let conflict_text_dek = unwrap_dek(
        &vmk,
        &conflict_text_enc.encryption_meta.wrapped_dek,
        orig_text_id,
    )
    .expect("unwrap conflict text dek");
    let conflict_text_blob =
        encrypt_item_blob(&conflict_text_dek, orig_text_id, text_plain).expect("enc conflict text");
    let conflict_text_sha = hex::encode(Sha256::digest(&conflict_text_blob));
    cache
        .put(
            &storage,
            Some(&conflict_text_sha),
            &conflict_text_blob,
            false,
            1004,
        )
        .expect("cache conflict text");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: conflict_text_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&conflict_text_sha).expect("r2 key"),
            mime_type: "text/markdown".to_string(),
            byte_size: conflict_text_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1004,
        })
        .expect("upsert conflict text meta");
    let mut conflict_text_meta = conflict_text_enc.encryption_meta;
    conflict_text_meta.source_item_id = Some(orig_text_id.to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("conflict-e2ee-text-blob-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_text_sha),
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": orig_text_id })),
                extracted_text: None,
                folder_id: Some(vault_folder.id),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_text_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1004,
        )
        .expect("create conflict text item");
    drop(storage);

    let ws_reopened =
        TypicaWorkspace::open(db_path, blobs_dir, 8 * 1024 * 1024).expect("reopen workspace");
    let locked_err = ws_reopened
        .export_item("conflict-e2ee-blob-1".to_string(), FfiExportFormat::Raw)
        .expect_err("locked vault must reject E2EE conflict-copy blob export");
    assert!(matches!(locked_err, FfiError::VaultLocked { .. }));

    assert!(
        ws_reopened
            .unlock_vault(passphrase.to_string())
            .expect("unlock vault")
    );

    let exported_bin = ws_reopened
        .export_item("conflict-e2ee-blob-1".to_string(), FfiExportFormat::Raw)
        .expect("unlocked e2ee conflict-copy binary blob export");
    assert_eq!(exported_bin.filename, "Conflict-Binary.bin");
    assert_eq!(exported_bin.bytes, bin_plain);
    assert!(exported_bin.text_preview.is_none());

    let exported_text_raw = ws_reopened
        .export_item(
            "conflict-e2ee-text-blob-1".to_string(),
            FfiExportFormat::Raw,
        )
        .expect("unlocked e2ee conflict-copy text blob raw export");
    assert_eq!(exported_text_raw.filename, "Conflict-Markdown.md");
    assert_eq!(exported_text_raw.bytes, text_plain);
    assert_eq!(
        exported_text_raw.text_preview.as_deref(),
        Some("ConflictMarkdownBlobBody42")
    );

    let exported_text_md = ws_reopened
        .export_item(
            "conflict-e2ee-text-blob-1".to_string(),
            FfiExportFormat::Markdown,
        )
        .expect("unlocked e2ee conflict-copy text blob markdown export");
    let md_str = String::from_utf8(exported_text_md.bytes).expect("utf8 md");
    assert!(md_str.contains("title: \"Conflict Markdown\"\n"));
    assert!(md_str.contains("ConflictMarkdownBlobBody42"));

    let exported_text_json = ws_reopened
        .export_item(
            "conflict-e2ee-text-blob-1".to_string(),
            FfiExportFormat::Json,
        )
        .expect("unlocked e2ee conflict-copy text blob json export");
    let json_val: Value = serde_json::from_slice(&exported_text_json.bytes).expect("parse json");
    assert_eq!(json_val["title"], "Conflict Markdown");
    assert_eq!(json_val["content_inline"], "ConflictMarkdownBlobBody42");

    let spoof_err = ws_reopened
        .export_item("conflict-spoof-blob-1".to_string(), FfiExportFormat::Raw)
        .expect_err("cross-folder spoofed conflict-copy blob export must fail");
    assert!(matches!(spoof_err, FfiError::Auth { .. }));
}

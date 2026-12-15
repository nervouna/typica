use std::sync::Arc;
use std::time::Instant;

use camino::Utf8PathBuf;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use typica_ffi::{
    FfiEncryptionMode, FfiItemCreate, FfiItemFilter, FfiItemKind, FfiItemPatch, FfiKeyModifiers,
    FfiKeymapEngine, FfiKeymapMode, FfiMarkdownDocument, FfiSyncConfig, FfiThemeAppearance,
    FfiVimMode, TypicaWorkspace, apply_json_patch_json, builtin_theme_presets,
    evaluate_jsonpath_json, extract_links, format_json, list_keymap_commands, query_jsonl_text,
    query_jsonl_viewport_from_file, query_xml_nodes, resolve_custom_theme_json, resolve_theme,
    sniff_jsonl_schema_from_file, validate_json,
};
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

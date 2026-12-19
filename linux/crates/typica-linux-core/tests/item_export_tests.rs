use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use typica_crypto::{derive_vault_master_key, encrypt_inline_item, encrypt_item_blob, unwrap_dek};
use typica_keymap::{CommandId, KeyCode, KeyEvent, KeymapMode, Modifiers};
use typica_linux_core::{
    ExportFormat, ExportedItem, ImeCoordinator, InMemoryKeyring, KEYMAP_OVERRIDES_CONFIG_KEY,
    LinuxCoreError, LinuxItemCreate, LinuxKeymapController, LinuxWorkspaceState, SecretKeyring,
    lookup_command, rank_commands,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemCreate, ItemKind,
};
use typica_storage::{BlobCache, Storage};

fn make_workspace() -> (TempDir, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws = LinuxWorkspaceState::open(&db_path, &blobs_dir, 32 * 1024 * 1024, keyring)
        .expect("open workspace");
    ws.bootstrap_cold_start(50).expect("cold start");
    (dir, ws)
}

struct MockSyncServer {
    base_url: String,
    shutdown: Arc<Notify>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockSyncServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
    {
        let shutdown = Arc::new(Notify::new());
        let shutdown_ref = shutdown.clone();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let handler = Arc::new(handler);

        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind listener");
                let addr = listener.local_addr().expect("local addr");
                addr_tx
                    .send(format!("http://127.0.0.1:{}", addr.port()))
                    .expect("send addr");
                loop {
                    tokio::select! {
                        _ = shutdown_ref.notified() => break,
                        accepted = listener.accept() => {
                            let Ok((mut stream, _)) = accepted else {
                                break;
                            };
                            let h = Arc::clone(&handler);
                            tokio::spawn(async move {
                                let (method, path) = read_http_head(&mut stream).await;
                                let (status, body) = h(&method, &path);
                                let reason = match status {
                                    200 => "OK",
                                    404 => "Not Found",
                                    _ => "Internal Server Error",
                                };
                                let raw = format!(
                                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                let _ = stream.write_all(raw.as_bytes()).await;
                                let _ = stream.shutdown().await;
                            });
                        }
                    }
                }
            });
        });

        let base_url = addr_rx.recv().expect("receive url");
        Self {
            base_url,
            shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for MockSyncServer {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

async fn read_http_head(stream: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let first_line = head.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    (method, path)
}

#[test]
fn export_item_markdown_raw_json_and_filename_sanitization() {
    let (dir, mut ws) = make_workspace();
    let folder = ws
        .create_folder("Specs", None, false)
        .expect("create folder");

    let note = ws
        .create_item(LinuxItemCreate {
            title: "Design: Doc / v1.2".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("# Heading\nBody line".to_string()),
            folder_id: Some(folder.id.clone()),
            pinned: false,
            tag_names: vec!["rust".to_string(), "linux".to_string()],
            encrypt: false,
        })
        .expect("create note");

    let md_export: ExportedItem = ws
        .export_item(&note.item.id, ExportFormat::Markdown)
        .expect("export markdown");
    assert_eq!(md_export.filename, "Design-Doc-v1.2.md");
    assert_eq!(md_export.mime_type, "text/markdown");
    let md_text = String::from_utf8(md_export.bytes.clone()).expect("utf8 markdown");
    assert_eq!(md_export.text_preview.as_deref(), Some(md_text.as_str()));
    assert!(md_text.starts_with("---\n"));
    assert!(md_text.contains(&format!("id: \"{}\"\n", note.item.id)));
    assert!(md_text.contains("title: \"Design: Doc / v1.2\"\n"));
    assert!(md_text.contains("kind: \"markdown\"\n"));
    assert!(md_text.contains("tags: [\"linux\",\"rust\"]\n"));
    assert!(md_text.contains(&format!("created_at: {}\n", note.item.created_at)));
    assert!(md_text.contains(&format!("updated_at: {}\n", note.item.updated_at)));
    assert!(md_text.contains("\n---\n\n# Heading\nBody line"));

    let raw_export = ws
        .export_item(&note.item.id, ExportFormat::Raw)
        .expect("export raw text");
    assert_eq!(raw_export.filename, "Design-Doc-v1.2.md");
    assert_eq!(raw_export.mime_type, "text/markdown");
    assert_eq!(raw_export.bytes, b"# Heading\nBody line");
    assert_eq!(
        raw_export.text_preview.as_deref(),
        Some("# Heading\nBody line")
    );

    let json_export = ws
        .export_item(&note.item.id, ExportFormat::Json)
        .expect("export json");
    assert_eq!(json_export.filename, "Design-Doc-v1.2.json");
    assert_eq!(json_export.mime_type, "application/json");
    let json_str = String::from_utf8(json_export.bytes.clone()).expect("utf8 json");
    assert_eq!(json_export.text_preview.as_deref(), Some(json_str.as_str()));
    let json_val: Value = serde_json::from_str(&json_str).expect("parse exported json");
    assert_eq!(json_val["id"], note.item.id);
    assert_eq!(json_val["kind"], "markdown");
    assert_eq!(json_val["mime_type"], "text/markdown");
    assert_eq!(json_val["title"], "Design: Doc / v1.2");
    assert_eq!(json_val["content_inline"], "# Heading\nBody line");
    assert!(json_val["blob_sha256"].is_null());
    assert_eq!(json_val["folder_id"], folder.id);
    assert_eq!(json_val["tags"], json!(["linux", "rust"]));
    assert_eq!(json_val["revision"], 1);

    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\xff\xfe".to_vec();
    let png_sha = ws
        .register_local_blob("image/png", &png_bytes, false)
        .expect("register png blob");
    let img = ws
        .create_item_with_blob(
            LinuxItemCreate {
                title: "Diagram Shot".to_string(),
                kind: ItemKind::Image,
                content_inline: Some("{\"filename\":\"diagram.png\"}".to_string()),
                folder_id: None,
                pinned: false,
                tag_names: vec![],
                encrypt: false,
            },
            Some(png_sha.clone()),
            Some("image/png".to_string()),
        )
        .expect("create image item");

    let raw_img = ws
        .export_item(&img.item.id, ExportFormat::Raw)
        .expect("export raw image");
    assert_eq!(raw_img.filename, "Diagram-Shot.png");
    assert_eq!(raw_img.mime_type, "image/png");
    assert_eq!(raw_img.bytes, png_bytes);
    assert!(raw_img.text_preview.is_none());

    let md_img = ws
        .export_item(&img.item.id, ExportFormat::Markdown)
        .expect("export markdown image");
    assert_eq!(md_img.filename, "Diagram-Shot.md");
    assert_eq!(md_img.mime_type, "text/markdown");
    let md_img_text = String::from_utf8(md_img.bytes).expect("utf8 md img");
    assert!(md_img_text.contains(&format!("![Diagram Shot](blob://{png_sha})")));

    let text_blob = "Cached UTF-8 log line 1\nline 2".to_string();
    let text_sha = ws
        .register_local_blob("text/plain", text_blob.as_bytes(), false)
        .expect("register text blob");
    let big_txt = ws
        .create_item_with_blob(
            LinuxItemCreate {
                title: "Large Log".to_string(),
                kind: ItemKind::Plaintext,
                content_inline: None,
                folder_id: None,
                pinned: false,
                tag_names: vec![],
                encrypt: false,
            },
            Some(text_sha.clone()),
            Some("text/plain".to_string()),
        )
        .expect("create text blob item");

    let raw_txt_blob = ws
        .export_item(&big_txt.item.id, ExportFormat::Raw)
        .expect("export raw text blob");
    assert_eq!(raw_txt_blob.filename, "Large-Log.txt");
    assert_eq!(raw_txt_blob.mime_type, "text/plain");
    assert_eq!(raw_txt_blob.bytes, text_blob.as_bytes());
    assert_eq!(
        raw_txt_blob.text_preview.as_deref(),
        Some(text_blob.as_str())
    );

    let md_txt_blob = ws
        .export_item(&big_txt.item.id, ExportFormat::Markdown)
        .expect("export markdown text blob");
    let md_txt_str = String::from_utf8(md_txt_blob.bytes).expect("utf8");
    assert!(md_txt_str.contains(&text_blob));

    let json_txt_blob = ws
        .export_item(&big_txt.item.id, ExportFormat::Json)
        .expect("export json text blob");
    let json_txt_val: Value =
        serde_json::from_slice(&json_txt_blob.bytes).expect("parse json text blob");
    assert_eq!(json_txt_val["content_inline"], text_blob);
    assert_eq!(json_txt_val["blob_sha256"], text_sha);

    let traversal = ws
        .create_item(LinuxItemCreate {
            title: "../../etc/passwd".to_string(),
            kind: ItemKind::Plaintext,
            content_inline: Some("safe".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create traversal item");
    let trav_exp = ws
        .export_item(&traversal.item.id, ExportFormat::Raw)
        .expect("export traversal item");
    assert!(!trav_exp.filename.contains('/'));
    assert!(!trav_exp.filename.contains('\\'));
    assert!(!trav_exp.filename.contains(".."));
    assert!(trav_exp.filename.ends_with(".txt"));

    let empty_title = ws
        .create_item(LinuxItemCreate {
            title: "../../..".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("fallback".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create empty-sanitized title item");
    let fallback_exp = ws
        .export_item(&empty_title.item.id, ExportFormat::Markdown)
        .expect("export fallback item");
    let expected_prefix = format!(
        "item-{}.md",
        empty_title.item.id.chars().take(8).collect::<String>()
    );
    assert_eq!(fallback_exp.filename, expected_prefix);

    let blobs_dir = dir.path().join("blobs");
    std::fs::remove_dir_all(&blobs_dir).expect("clear blobs dir");
    std::fs::create_dir_all(&blobs_dir).expect("recreate blobs dir");
    let missing_blob_err = ws
        .export_item(&img.item.id, ExportFormat::Raw)
        .expect_err("raw export without cached blob must fail");
    assert!(matches!(missing_blob_err, LinuxCoreError::NotFound(_)));

    let missing_err = ws
        .export_item("non-existent-item", ExportFormat::Markdown)
        .expect_err("missing item must return NotFound");
    assert!(matches!(missing_err, LinuxCoreError::NotFound(_)));

    ws.delete_item(&note.item.id, false, "owner")
        .expect("soft delete");
    let deleted_err = ws
        .export_item(&note.item.id, ExportFormat::Raw)
        .expect_err("soft-deleted item must return NotFound");
    assert!(matches!(deleted_err, LinuxCoreError::NotFound(_)));
}

#[test]
fn item_export_command_commits_dirty_draft_and_handles_conflicts() {
    let (_dir, mut ws) = make_workspace();

    let ranked = rank_commands("item.export");
    assert!(!ranked.is_empty());
    assert_eq!(ranked[0].descriptor.id, CommandId::ItemExport);
    assert_eq!(
        lookup_command("item.export").map(|d| d.id),
        Some(CommandId::ItemExport)
    );

    let no_sel_err = ws
        .dispatch_command(CommandId::ItemExport)
        .expect_err("export without selection must fail");
    assert!(matches!(no_sel_err, LinuxCoreError::InvalidInput(_)));
    assert!(!ws.layout().is_export_sheet_open);

    let note = ws
        .create_item(LinuxItemCreate {
            title: "Original Export Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Original body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec!["draft".to_string()],
            encrypt: false,
        })
        .expect("create note");

    ws.select_item(Some(&note.item.id)).expect("select note");
    ws.layout_mut().open_command_palette();
    ws.layout_mut().draft.title_draft = "Edited Before Export".to_string();
    ws.layout_mut().draft.content_draft = "Edited markdown body".to_string();
    assert!(ws.layout().draft.is_dirty());

    let handled = ws
        .dispatch_command(CommandId::ItemExport)
        .expect("dispatch item.export commits dirty draft");
    assert!(handled);
    assert!(!ws.layout().is_command_palette_open);
    assert!(ws.layout().is_export_sheet_open);
    assert!(!ws.layout().draft.is_dirty());

    let exported = ws
        .export_item(&note.item.id, ExportFormat::Markdown)
        .expect("export committed note");
    assert_eq!(exported.filename, "Edited-Before-Export.md");
    let text = String::from_utf8(exported.bytes).expect("utf8");
    assert!(text.contains("title: \"Edited Before Export\""));
    assert!(text.contains("Edited markdown body"));

    ws.close_export_sheet();
    assert!(!ws.layout().is_export_sheet_open);

    ws.layout_mut().draft.title_draft = "Conflicting Draft".to_string();
    ws.layout_mut().draft.base_revision = Some(1);
    let conflict_err = ws
        .dispatch_command(CommandId::ItemExport)
        .expect_err("stale base_revision draft must fail with conflict");
    assert!(matches!(conflict_err, LinuxCoreError::Conflict(_)));
    assert!(!ws.layout().is_export_sheet_open);
}

#[test]
fn item_export_enforces_app_lock_and_e2ee_vault_lock() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let mut ws = LinuxWorkspaceState::open(&db_path, &blobs_dir, 32 * 1024 * 1024, keyring.clone())
        .expect("open workspace");
    ws.bootstrap_cold_start(50).expect("cold start");
    ws.set_local_pin("4321").expect("set pin");
    ws.setup_vault_with_recovery("vault-pass-export")
        .expect("setup vault");

    let vault_folder = ws
        .create_folder("Private", None, true)
        .expect("create vault folder");
    let plain_note = ws
        .create_item(LinuxItemCreate {
            title: "Plain Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Public text".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain note");
    let e2ee_note = ws
        .create_item(LinuxItemCreate {
            title: "Secret Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("TopSecretBody99".to_string()),
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: vec!["secret".to_string()],
            encrypt: true,
        })
        .expect("create e2ee note");

    drop(ws);

    let storage = Storage::open(&db_path).expect("open storage");
    let salt = storage
        .get_sync_state("vault_kdf_salt")
        .expect("get salt")
        .expect("salt present");
    let vmk = derive_vault_master_key("vault-pass-export", &salt).expect("vmk");
    let blob_plain = b"EncryptedBlobSecretPayload".to_vec();
    let blob_id = "e2ee-blob-export-1";
    let enc_title =
        encrypt_inline_item(&vmk, "vk_1", blob_id, "Secret Binary", None).expect("encrypt title");
    let enc_meta = enc_title.encryption_meta;
    let dek = unwrap_dek(&vmk, &enc_meta.wrapped_dek, blob_id).expect("unwrap dek");
    let enc_blob = encrypt_item_blob(&dek, blob_id, &blob_plain).expect("encrypt blob");
    let enc_sha = hex::encode(Sha256::digest(&enc_blob));
    let cache = BlobCache::new(&blobs_dir, 32 * 1024 * 1024).expect("cache");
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
            "owner",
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
            "owner",
            1000,
        )
        .expect("create vault folder plain item");
    drop(storage);

    let mut reopened =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 32 * 1024 * 1024, keyring).expect("reopen");
    reopened.bootstrap_cold_start(50).expect("cold start");
    assert!(reopened.is_app_locked());
    assert!(!reopened.is_vault_unlocked());

    let app_locked_err = reopened
        .export_item(&plain_note.item.id, ExportFormat::Markdown)
        .expect_err("app lock must reject export_item");
    assert!(matches!(app_locked_err, LinuxCoreError::Auth(_)));

    let app_locked_dispatch = reopened
        .dispatch_command(CommandId::ItemExport)
        .expect_err("app lock must reject item.export dispatch");
    assert!(matches!(app_locked_dispatch, LinuxCoreError::Auth(_)));

    assert!(reopened.unlock_app_with_pin("4321").expect("unlock app"));
    assert!(!reopened.is_app_locked());
    assert!(!reopened.is_vault_unlocked());

    let plain_ok = reopened
        .export_item(&plain_note.item.id, ExportFormat::Raw)
        .expect("plain note exports while vault locked");
    assert_eq!(plain_ok.bytes, b"Public text");

    for format in [
        ExportFormat::Markdown,
        ExportFormat::Raw,
        ExportFormat::Json,
    ] {
        let locked_err = reopened
            .export_item(&e2ee_note.item.id, format)
            .expect_err("locked vault must reject E2EE export");
        assert!(matches!(locked_err, LinuxCoreError::VaultLocked(_)));
    }

    let vault_folder_locked = reopened
        .export_item("vault-folder-unencrypted-row", ExportFormat::Raw)
        .expect_err("locked vault must reject vault folder item export");
    assert!(matches!(
        vault_folder_locked,
        LinuxCoreError::VaultLocked(_)
    ));

    reopened
        .select_item(Some(&e2ee_note.item.id))
        .expect("select e2ee note while locked");
    let dispatch_vault_locked = reopened
        .dispatch_command(CommandId::ItemExport)
        .expect_err("dispatch item.export on locked E2EE item must fail");
    assert!(matches!(
        dispatch_vault_locked,
        LinuxCoreError::VaultLocked(_)
    ));
    assert!(!reopened.layout().is_export_sheet_open);

    assert!(
        reopened
            .unlock_vault("vault-pass-export")
            .expect("unlock vault")
    );

    let md_unlocked = reopened
        .export_item(&e2ee_note.item.id, ExportFormat::Markdown)
        .expect("unlocked e2ee markdown export");
    assert_eq!(md_unlocked.filename, "Secret-Note.md");
    let md_str = String::from_utf8(md_unlocked.bytes).expect("utf8");
    assert!(md_str.contains("title: \"Secret Note\"\n"));
    assert!(md_str.contains("TopSecretBody99"));
    assert!(!md_str.contains(ENCRYPTED_TITLE_PLACEHOLDER));

    let raw_unlocked = reopened
        .export_item(&e2ee_note.item.id, ExportFormat::Raw)
        .expect("unlocked e2ee raw export");
    assert_eq!(raw_unlocked.filename, "Secret-Note.md");
    assert_eq!(raw_unlocked.bytes, b"TopSecretBody99");
    assert_eq!(
        raw_unlocked.text_preview.as_deref(),
        Some("TopSecretBody99")
    );

    let json_unlocked = reopened
        .export_item(&e2ee_note.item.id, ExportFormat::Json)
        .expect("unlocked e2ee json export");
    let json_val: Value = serde_json::from_slice(&json_unlocked.bytes).expect("parse json");
    assert_eq!(json_val["title"], "Secret Note");
    assert_eq!(json_val["content_inline"], "TopSecretBody99");
    assert_eq!(json_val["tags"], json!(["secret"]));

    let blob_unlocked = reopened
        .export_item(blob_id, ExportFormat::Raw)
        .expect("unlocked e2ee blob export");
    assert_eq!(blob_unlocked.filename, "Secret-Binary.bin");
    assert_eq!(blob_unlocked.bytes, blob_plain);
    assert!(blob_unlocked.text_preview.is_none());

    assert!(
        reopened
            .dispatch_command(CommandId::ItemExport)
            .expect("dispatch item.export on unlocked E2EE item")
    );
    assert!(reopened.layout().is_export_sheet_open);
}

#[test]
fn remote_keymap_override_with_item_export_is_gated_until_approved() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Keymap Gated Export".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Export content".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");
    ws.select_item(Some(&note.item.id)).expect("select note");

    let remote_v1 = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+Alt+e", "command": "item.export" }
        ],
        "presets": {}
    });
    let remote_v2 = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+Alt+x", "command": "item.export" }
        ],
        "presets": {}
    });

    let deltas = Arc::new(Mutex::new(VecDeque::from(vec![
        (
            1_u64,
            json!({
                "since_seq": 0,
                "latest_seq": 1,
                "has_more": false,
                "entries": [{
                    "seq": 1,
                    "entity_type": "config",
                    "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
                    "op": "upsert",
                    "created_at": 1_000_i64,
                    "payload": null
                }],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [{
                        "key": KEYMAP_OVERRIDES_CONFIG_KEY,
                        "value": remote_v1,
                        "revision": 1,
                        "updated_at": 1_000_i64
                    }]
                }
            })
            .to_string(),
        ),
        (
            2_u64,
            json!({
                "since_seq": 1,
                "latest_seq": 2,
                "has_more": false,
                "entries": [{
                    "seq": 2,
                    "entity_type": "config",
                    "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
                    "op": "upsert",
                    "created_at": 2_000_i64,
                    "payload": null
                }],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [{
                        "key": KEYMAP_OVERRIDES_CONFIG_KEY,
                        "value": remote_v2,
                        "revision": 2,
                        "updated_at": 2_000_i64
                    }]
                }
            })
            .to_string(),
        ),
    ])));

    let gate = Arc::new(Mutex::new(1_u64));
    let deltas_ref = deltas.clone();
    let gate_ref = gate.clone();
    let server = MockSyncServer::start(move |method, path| {
        if method == "GET" && path.starts_with("/v1/sync/delta") {
            let max_allowed = *gate_ref.lock().expect("gate lock");
            let mut guard = deltas_ref.lock().expect("deltas lock");
            if let Some((seq, _)) = guard.front()
                && *seq <= max_allowed
            {
                let (_seq, body) = guard.pop_front().expect("front");
                return (200, body);
            }
            return (
                200,
                json!({
                    "since_seq": max_allowed,
                    "latest_seq": max_allowed,
                    "has_more": false,
                    "entries": [],
                    "entities": { "items": [], "folders": [], "tags": [], "config": [] }
                })
                .to_string(),
            );
        }
        if method == "POST" && path == "/v1/sync/push" {
            let seq = *gate_ref.lock().expect("gate lock");
            return (
                200,
                json!({ "results": [], "conflicts": [], "latest_seq": seq }).to_string(),
            );
        }
        (404, json!({ "error": "not found" }).to_string())
    });

    ws.configure_pat(&server.base_url, "pat_export_keymap")
        .expect("configure pat");
    ws.sync_now().expect("pull remote v1");

    let pending_v1 = ws
        .pending_remote_keymap_overrides()
        .expect("remote item.export override must be held pending");
    assert_eq!(pending_v1.revision, 1);
    assert_eq!(
        pending_v1.sensitive_commands,
        vec!["item.export".to_string()]
    );
    assert!(!ws.is_active_keymap_overrides_locally_approved());

    let mut controller =
        LinuxKeymapController::new(KeymapMode::Default, ImeCoordinator::system_default());
    controller
        .apply_synced_config_with_approval(
            ws.keymap_mode(),
            ws.keymap_overrides_json(),
            ws.is_active_keymap_overrides_locally_approved(),
        )
        .expect("apply unapproved config");

    let blocked_hit = controller.handle_key(KeyEvent::new(
        KeyCode::Char('e'),
        Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
            meta: false,
        },
    ));
    assert!(
        !blocked_hit
            .commands
            .iter()
            .any(|c| c.command == CommandId::ItemExport)
    );

    ws.reject_pending_remote_keymap_overrides()
        .expect("reject pending v1");
    assert!(ws.pending_remote_keymap_overrides().is_none());
    controller
        .apply_synced_config_with_approval(
            ws.keymap_mode(),
            ws.keymap_overrides_json(),
            ws.is_active_keymap_overrides_locally_approved(),
        )
        .expect("apply after reject");
    let after_reject = controller.handle_key(KeyEvent::new(
        KeyCode::Char('e'),
        Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
            meta: false,
        },
    ));
    assert!(
        !after_reject
            .commands
            .iter()
            .any(|c| c.command == CommandId::ItemExport)
    );

    *gate.lock().expect("gate lock") = 2;
    ws.sync_now().expect("pull remote v2");
    let pending_v2 = ws
        .pending_remote_keymap_overrides()
        .expect("remote v2 must be held pending");
    assert_eq!(pending_v2.revision, 2);
    assert_eq!(
        pending_v2.sensitive_commands,
        vec!["item.export".to_string()]
    );

    ws.approve_pending_remote_keymap_overrides()
        .expect("approve remote v2")
        .expect("pending approved");
    assert!(ws.pending_remote_keymap_overrides().is_none());
    assert!(ws.is_active_keymap_overrides_locally_approved());

    controller
        .apply_synced_config_with_approval(
            ws.keymap_mode(),
            ws.keymap_overrides_json(),
            ws.is_active_keymap_overrides_locally_approved(),
        )
        .expect("apply approved config");

    let approved_hit = controller.handle_key(KeyEvent::new(
        KeyCode::Char('x'),
        Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
            meta: false,
        },
    ));
    assert_eq!(approved_hit.commands.len(), 1);
    assert_eq!(approved_hit.commands[0].command, CommandId::ItemExport);

    assert!(
        ws.dispatch_command(approved_hit.commands[0].command)
            .expect("dispatch approved item.export")
    );
    assert!(ws.layout().is_export_sheet_open);
    let exported = ws
        .export_item(&note.item.id, ExportFormat::Markdown)
        .expect("export after approved keymap");
    assert_eq!(exported.filename, "Keymap-Gated-Export.md");
}

#[test]
fn item_export_handles_e2ee_blob_backed_conflict_copies() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let mut ws = LinuxWorkspaceState::open(&db_path, &blobs_dir, 32 * 1024 * 1024, keyring.clone())
        .expect("open workspace");
    ws.bootstrap_cold_start(50).expect("cold start");
    let setup = ws
        .setup_vault_with_recovery("vault-pass-conflict-blob")
        .expect("setup vault");
    let vault_folder = ws
        .create_folder("Private Conflicts", None, true)
        .expect("create vault folder");

    let orig_text = ws
        .create_item(LinuxItemCreate {
            title: "Original Vault Text".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Original body".to_string()),
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create original text item");
    let orig_bin = ws
        .create_item(LinuxItemCreate {
            title: "Original Vault File".to_string(),
            kind: ItemKind::File,
            content_inline: None,
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create original binary item");
    ws.lock_vault().expect("lock vault");

    let vmk = derive_vault_master_key("vault-pass-conflict-blob", &setup.vault_kdf_salt)
        .expect("derive vmk");
    let storage = Storage::open(&db_path).expect("open storage");
    let cache = BlobCache::new(&blobs_dir, 32 * 1024 * 1024).expect("cache");

    let conflict_text_id = "01JCONFLICTBLOBTEXT000001";
    let conflict_text_body = b"Conflict blob markdown body\nline two".to_vec();
    let enc_text_head =
        encrypt_inline_item(&vmk, "vk_1", &orig_text.item.id, "Conflict Text Blob", None)
            .expect("encrypt conflict text head");
    let mut conflict_text_meta = enc_text_head.encryption_meta.clone();
    conflict_text_meta.source_item_id = Some(orig_text.item.id.clone());
    let text_dek = unwrap_dek(&vmk, &conflict_text_meta.wrapped_dek, &orig_text.item.id)
        .expect("unwrap source text dek");
    let enc_text_blob = encrypt_item_blob(&text_dek, &orig_text.item.id, &conflict_text_body)
        .expect("encrypt conflict text blob");
    let enc_text_sha = hex::encode(Sha256::digest(&enc_text_blob));
    cache
        .put(&storage, Some(&enc_text_sha), &enc_text_blob, false, 1000)
        .expect("cache conflict text blob");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: enc_text_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&enc_text_sha).expect("r2 key"),
            mime_type: "text/markdown".to_string(),
            byte_size: enc_text_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1000,
        })
        .expect("upsert conflict text blob meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(conflict_text_id.to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(enc_text_sha.clone()),
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": orig_text.item.id })),
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&conflict_text_meta).expect("text meta json"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1000,
        )
        .expect("create conflict text blob item");

    let conflict_bin_id = "01JCONFLICTBLOBBIN0000001";
    let conflict_bin_body = b"\x89PNG\r\n\x1a\nCONFLICT_BINARY_PAYLOAD".to_vec();
    let enc_bin_head = encrypt_inline_item(
        &vmk,
        "vk_1",
        &orig_bin.item.id,
        "Conflict Binary Blob",
        None,
    )
    .expect("encrypt conflict binary head");
    let mut conflict_bin_meta = enc_bin_head.encryption_meta.clone();
    conflict_bin_meta.source_item_id = Some(orig_bin.item.id.clone());
    let bin_dek = unwrap_dek(&vmk, &conflict_bin_meta.wrapped_dek, &orig_bin.item.id)
        .expect("unwrap source binary dek");
    let enc_bin_blob = encrypt_item_blob(&bin_dek, &orig_bin.item.id, &conflict_bin_body)
        .expect("encrypt conflict binary blob");
    let enc_bin_sha = hex::encode(Sha256::digest(&enc_bin_blob));
    cache
        .put(&storage, Some(&enc_bin_sha), &enc_bin_blob, false, 1000)
        .expect("cache conflict binary blob");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: enc_bin_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&enc_bin_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: enc_bin_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 1000,
        })
        .expect("upsert conflict binary blob meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(conflict_bin_id.to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(enc_bin_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: Some(json!({ "conflict_of": orig_bin.item.id })),
                extracted_text: None,
                folder_id: Some(vault_folder.id),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&conflict_bin_meta).expect("binary meta json"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            1000,
        )
        .expect("create conflict binary blob item");
    drop(storage);

    for format in [
        ExportFormat::Raw,
        ExportFormat::Markdown,
        ExportFormat::Json,
    ] {
        let locked_text_err = ws
            .export_item(conflict_text_id, format)
            .expect_err("locked vault must reject text conflict-copy blob export");
        assert!(matches!(locked_text_err, LinuxCoreError::VaultLocked(_)));
    }
    let locked_bin_err = ws
        .export_item(conflict_bin_id, ExportFormat::Raw)
        .expect_err("locked vault must reject binary conflict-copy blob export");
    assert!(matches!(locked_bin_err, LinuxCoreError::VaultLocked(_)));

    assert!(
        ws.unlock_vault("vault-pass-conflict-blob")
            .expect("unlock vault")
    );

    let raw_text = ws
        .export_item(conflict_text_id, ExportFormat::Raw)
        .expect("export raw text conflict-copy blob");
    assert_eq!(raw_text.filename, "Conflict-Text-Blob.md");
    assert_eq!(raw_text.bytes, conflict_text_body);
    assert_eq!(
        raw_text.text_preview.as_deref(),
        Some("Conflict blob markdown body\nline two")
    );

    let md_text = ws
        .export_item(conflict_text_id, ExportFormat::Markdown)
        .expect("export markdown text conflict-copy blob");
    assert_eq!(md_text.filename, "Conflict-Text-Blob.md");
    let md_str = String::from_utf8(md_text.bytes).expect("utf8 md");
    assert!(md_str.contains("title: \"Conflict Text Blob\"\n"));
    assert!(md_str.contains("Conflict blob markdown body\nline two"));

    let json_text = ws
        .export_item(conflict_text_id, ExportFormat::Json)
        .expect("export json text conflict-copy blob");
    let json_val: Value = serde_json::from_slice(&json_text.bytes).expect("parse json");
    assert_eq!(json_val["title"], "Conflict Text Blob");
    assert_eq!(
        json_val["content_inline"],
        "Conflict blob markdown body\nline two"
    );
    assert_eq!(json_val["blob_sha256"], enc_text_sha);

    let raw_bin = ws
        .export_item(conflict_bin_id, ExportFormat::Raw)
        .expect("export raw binary conflict-copy blob");
    assert_eq!(raw_bin.filename, "Conflict-Binary-Blob.bin");
    assert_eq!(raw_bin.bytes, conflict_bin_body);
    assert!(raw_bin.text_preview.is_none());
}

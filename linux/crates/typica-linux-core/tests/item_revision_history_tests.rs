use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use typica_linux_core::{
    InMemoryKeyring, LinuxCoreError, LinuxItemCreate, LinuxItemPatch, LinuxWorkspaceState,
    SaveDraftOutcome, SearchMode, SecretKeyring,
};
use typica_model::{ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemKind};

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
    let mut chunk = [0u8; 2048];
    let mut header_end = None;
    let mut content_length = 0usize;
    loop {
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let head = String::from_utf8_lossy(&buf[..pos]);
            for line in head.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_length
        {
            break;
        }
    }
    let end = header_end.unwrap_or(buf.len());
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let request_line = head.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let path = target
        .split_once('?')
        .map_or(target.clone(), |(p, _)| p.to_string());
    (method, path)
}

fn open_workspace() -> (TempDir, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");
    (dir, ws)
}

#[test]
fn selected_revisions_lifecycle_tracks_selection_save_deselect_and_app_lock() {
    let (dir, mut ws) = open_workspace();
    assert!(ws.selected_revisions().is_empty());
    assert!(!ws.is_selected_revisions_vault_locked());

    let note_a = ws
        .create_item(LinuxItemCreate {
            title: "Alpha v1".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Alpha body v1".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create alpha");
    let note_b = ws
        .create_item(LinuxItemCreate {
            title: "Beta v1".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Beta body v1".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create beta");

    ws.select_item(Some(&note_a.item.id)).expect("select alpha");
    assert_eq!(ws.selected_revisions().len(), 1);
    assert_eq!(ws.selected_revisions()[0].revision, 1);
    assert_eq!(ws.selected_revisions()[0].title, "Alpha v1");

    ws.layout_mut().draft.title_draft = "Alpha v2".to_string();
    ws.layout_mut().draft.content_draft = "Alpha body v2".to_string();
    assert!(matches!(
        ws.save_dirty_draft("owner").expect("save alpha v2"),
        SaveDraftOutcome::Saved(_)
    ));
    assert_eq!(ws.selected_revisions().len(), 2);
    assert_eq!(ws.selected_revisions()[0].revision, 2);
    assert_eq!(ws.selected_revisions()[0].title, "Alpha v2");
    assert_eq!(ws.selected_revisions()[1].revision, 1);
    assert_eq!(ws.selected_revisions()[1].title, "Alpha v1");

    ws.select_item(Some(&note_b.item.id)).expect("select beta");
    assert_eq!(ws.selected_revisions().len(), 1);
    assert_eq!(ws.selected_revisions()[0].item_id, note_b.item.id);
    assert_eq!(ws.selected_revisions()[0].title, "Beta v1");

    ws.select_item(None).expect("deselect");
    assert!(ws.selected_revisions().is_empty());

    ws.select_item(Some(&note_a.item.id))
        .expect("reselect alpha");
    assert_eq!(ws.selected_revisions().len(), 2);

    ws.set_local_pin("4321").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(ws.selected_revisions().is_empty());
    let locked_err = ws.restore_selected_item_revision(1);
    assert!(matches!(locked_err, Err(LinuxCoreError::Auth(_))));

    assert!(ws.unlock_app_with_pin("4321").expect("unlock app"));
    assert_eq!(ws.selected_revisions().len(), 2);
    assert_eq!(ws.selected_revisions()[0].revision, 2);

    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring2: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut reopened = LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring2)
        .expect("reopen");
    let snap = reopened.bootstrap_cold_start(20).expect("cold start");
    assert!(reopened.is_app_locked());
    assert_eq!(
        snap.last_open_item_id.as_deref(),
        Some(note_a.item.id.as_str())
    );
    assert!(reopened.selected_revisions().is_empty());

    assert!(
        reopened
            .unlock_app_with_pin("4321")
            .expect("unlock reopened")
    );
    assert_eq!(reopened.selected_revisions().len(), 2);
    assert_eq!(reopened.selected_revisions()[0].title, "Alpha v2");
}

#[test]
fn selected_revisions_vault_unlock_lock_and_locked_restore_isolation() {
    let (_dir, mut ws) = open_workspace();
    ws.setup_vault("vault-rev-pass").expect("setup vault");
    let vault = ws.create_folder("Vault", None, true).expect("vault folder");

    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Secret Note v1".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Secret content v1".to_string()),
            folder_id: Some(vault.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create secret");
    let patched = ws
        .patch_item(
            &secret.item.id,
            LinuxItemPatch {
                base_revision: secret.item.revision,
                title: Some("Secret Note v2".to_string()),
                content_inline: Some("Secret content v2".to_string()),
                ..Default::default()
            },
            "editor",
        )
        .expect("patch secret");
    assert_eq!(patched.item.revision, 2);

    let plain = ws
        .create_item(LinuxItemCreate {
            title: "Plain Note v1".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Plain body v1".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain");

    ws.select_item(Some(&secret.item.id))
        .expect("select secret while unlocked");
    assert!(!ws.is_selected_revisions_vault_locked());
    assert_eq!(ws.selected_revisions().len(), 2);
    assert_eq!(ws.selected_revisions()[0].revision, 2);
    assert_eq!(ws.selected_revisions()[0].title, "Secret Note v2");
    assert_ne!(
        ws.selected_revisions()[0].title,
        ENCRYPTED_TITLE_PLACEHOLDER
    );
    assert_eq!(ws.selected_revisions()[0].actor, "editor");
    assert_eq!(ws.selected_revisions()[1].revision, 1);
    assert_eq!(ws.selected_revisions()[1].title, "Secret Note v1");

    ws.lock_vault().expect("lock vault");
    assert!(ws.is_selected_revisions_vault_locked());
    assert!(ws.selected_revisions().is_empty());
    let locked_err = ws.restore_selected_item_revision(1);
    assert!(matches!(locked_err, Err(LinuxCoreError::VaultLocked(_))));
    assert_eq!(
        ws.list_item_revisions(&secret.item.id)
            .expect("raw revisions unchanged")
            .len(),
        2
    );

    ws.select_item(Some(&plain.item.id))
        .expect("select plain while vault locked");
    assert!(!ws.is_selected_revisions_vault_locked());
    assert_eq!(ws.selected_revisions().len(), 1);
    assert_eq!(ws.selected_revisions()[0].title, "Plain Note v1");

    ws.select_item(Some(&secret.item.id))
        .expect("select secret while vault locked");
    assert!(ws.is_selected_revisions_vault_locked());
    assert!(ws.selected_revisions().is_empty());

    assert!(ws.unlock_vault("vault-rev-pass").expect("unlock vault"));
    assert!(!ws.is_selected_revisions_vault_locked());
    assert_eq!(ws.selected_revisions().len(), 2);
    assert_eq!(ws.selected_revisions()[0].title, "Secret Note v2");

    ws.layout_mut().draft.title_draft = "Secret Note Unsaved v3".to_string();
    ws.layout_mut().draft.content_draft = "Secret unsaved body".to_string();
    let restored = ws
        .restore_selected_item_revision(1)
        .expect("restore rev 1 while unlocked");
    assert_eq!(restored.item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(restored.item.revision, 4);
    assert_eq!(restored.item.title, "Secret Note v1");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Secret content v1")
    );
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Secret Note v1");
    assert_eq!(ws.layout().draft.content_draft, "Secret content v1");
    assert_eq!(ws.layout().draft.base_revision, Some(4));

    assert_eq!(ws.selected_revisions().len(), 4);
    assert_eq!(ws.selected_revisions()[0].revision, 4);
    assert_eq!(ws.selected_revisions()[0].title, "Secret Note v1");
    assert_eq!(ws.selected_revisions()[1].revision, 3);
    assert_eq!(ws.selected_revisions()[1].title, "Secret Note Unsaved v3");
}

#[test]
fn restore_selected_item_revision_flushes_dirty_draft_refreshes_state_and_invalidates_search() {
    let (_dir, mut ws) = open_workspace();
    let created = ws
        .create_item(LinuxItemCreate {
            title: "Alpha Original".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha_unique_token body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    ws.patch_item(
        &created.item.id,
        LinuxItemPatch {
            base_revision: created.item.revision,
            title: Some("Beta Updated".to_string()),
            content_inline: Some("beta_unique_token body".to_string()),
            ..Default::default()
        },
        "owner",
    )
    .expect("patch note");

    ws.select_item(Some(&created.item.id)).expect("select note");

    let beta_before = ws
        .search_with_mode("beta_unique_token", SearchMode::Local, None, None, 20, 0)
        .expect("search beta");
    assert_eq!(beta_before.hits.len(), 1);
    assert!(
        ws.search_state()
            .matches_active_results("beta_unique_token", None, None)
    );

    ws.layout_mut().draft.title_draft = "Gamma Dirty Draft".to_string();
    ws.layout_mut().draft.content_draft = "gamma_unsaved_token body".to_string();
    assert!(ws.layout().draft.is_dirty());

    let restored = ws
        .restore_selected_item_revision(1)
        .expect("restore revision 1");
    assert_eq!(restored.item.revision, 4);
    assert_eq!(restored.item.title, "Alpha Original");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("alpha_unique_token body")
    );

    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Alpha Original");
    assert_eq!(ws.layout().draft.content_draft, "alpha_unique_token body");
    assert_eq!(ws.layout().draft.base_revision, Some(4));

    let item_row = ws
        .items()
        .iter()
        .find(|i| i.id == created.item.id)
        .expect("item in filtered list");
    assert_eq!(item_row.title, "Alpha Original");
    assert_eq!(item_row.revision, 4);

    assert!(
        !ws.search_state()
            .matches_active_results("beta_unique_token", None, None)
    );
    assert!(ws.search_state().hits.is_empty());

    let beta_after = ws
        .search_with_mode("beta_unique_token", SearchMode::Local, None, None, 20, 0)
        .expect("search beta after restore");
    assert!(beta_after.hits.is_empty());
    let alpha_after = ws
        .search_with_mode("alpha_unique_token", SearchMode::Local, None, None, 20, 0)
        .expect("search alpha after restore");
    assert_eq!(alpha_after.hits.len(), 1);
    assert_eq!(alpha_after.hits[0].item_id, created.item.id);

    let revs = ws.selected_revisions();
    assert_eq!(revs.len(), 4);
    assert_eq!(revs[0].revision, 4);
    assert_eq!(revs[0].title, "Alpha Original");
    assert_eq!(revs[1].revision, 3);
    assert_eq!(revs[1].title, "Gamma Dirty Draft");
    assert_eq!(revs[2].revision, 2);
    assert_eq!(revs[3].revision, 1);
}

#[test]
fn restore_selected_item_revision_preserves_conflict_draft_on_error() {
    let (_dir, mut ws) = open_workspace();
    assert!(matches!(
        ws.restore_selected_item_revision(1),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    let created = ws
        .create_item(LinuxItemCreate {
            title: "Base Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Base body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create");

    ws.select_item(Some(&created.item.id)).expect("select");
    ws.layout_mut().draft.title_draft = "Local Unsaved Conflict".to_string();
    ws.layout_mut().draft.content_draft = "Local unsaved conflict body".to_string();

    assert!(matches!(
        ws.restore_selected_item_revision(999),
        Err(LinuxCoreError::NotFound(_))
    ));
    assert!(ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Local Unsaved Conflict");

    ws.patch_item(
        &created.item.id,
        LinuxItemPatch {
            base_revision: created.item.revision,
            title: Some("Remote Concurrent Update".to_string()),
            content_inline: Some("Remote concurrent body".to_string()),
            ..Default::default()
        },
        "sync",
    )
    .expect("concurrent patch");

    let err = ws.restore_selected_item_revision(1);
    assert!(matches!(err, Err(LinuxCoreError::Conflict(_))));
    assert!(ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Local Unsaved Conflict");
    assert_eq!(
        ws.layout().draft.content_draft,
        "Local unsaved conflict body"
    );
    assert!(ws.layout().draft.conflict.is_some());
    assert_eq!(
        ws.get_item(&created.item.id)
            .expect("get")
            .expect("exists")
            .item
            .revision,
        2
    );
}

#[test]
fn selected_revisions_refreshes_on_sync_pull() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let storage = typica_storage::Storage::open(&db_path).expect("open storage");
    let local = storage
        .create_item(
            typica_model::ItemCreate {
                id: Some("sync-rev-item-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some("Sync Note v1".to_string()),
                content_inline: Some("Sync body v1".to_string()),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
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
        .expect("seed item");
    drop(storage);

    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");
    ws.select_item(Some(&local.item.id)).expect("select local");
    assert_eq!(ws.selected_revisions().len(), 1);
    assert_eq!(ws.selected_revisions()[0].title, "Sync Note v1");

    let item_id = local.item.id.clone();
    let seq_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let seq_for_server = Arc::clone(&seq_counter);
    let server = MockSyncServer::start(move |method, path| {
        if method == "GET" && path == "/v1/sync/delta" {
            let phase = seq_for_server.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if phase == 0 {
                return (
                    200,
                    json!({
                        "since_seq": 0,
                        "latest_seq": 1,
                        "has_more": false,
                        "entries": [
                            {
                                "seq": 1,
                                "entity_type": "item",
                                "entity_id": item_id,
                                "op": "upsert",
                                "payload": null,
                                "created_at": 2000
                            }
                        ],
                        "entities": {
                            "items": [
                                {
                                    "id": item_id,
                                    "folder_id": null,
                                    "kind": "markdown",
                                    "mime_type": "text/markdown",
                                    "title": ENCRYPTED_TITLE_PLACEHOLDER,
                                    "content_inline": "ciphertext",
                                    "blob_sha256": null,
                                    "encryption_mode": "e2ee_v1",
                                    "encryption_meta": {"v": 1, "key_id": "vk_1", "nonce": "abc", "wrapped_dek": "def"},
                                    "ai_index_status": "disabled",
                                    "byte_size": 10,
                                    "metadata": {},
                                    "pinned": false,
                                    "revision": 2,
                                    "created_at": 1000,
                                    "updated_at": 2000,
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
                    .to_string(),
                );
            }
            return (
                200,
                json!({
                    "since_seq": 1,
                    "latest_seq": 2,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 2,
                            "entity_type": "item",
                            "entity_id": item_id,
                            "op": "delete",
                            "payload": null,
                            "created_at": 3000
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": []
                    }
                })
                .to_string(),
            );
        }
        (404, "{}".to_string())
    });

    ws.configure_sync(&server.base_url, Some("sync-token".to_string()))
        .expect("configure sync");
    let report = ws.pull_now().expect("pull_now e2ee upgrade");
    assert_eq!(report.pulled_changes, 1);
    assert!(ws.layout().draft.locked);
    assert!(ws.is_selected_revisions_vault_locked());
    assert!(ws.selected_revisions().is_empty());

    let delete_report = ws.pull_now().expect("pull_now delete");
    assert_eq!(delete_report.pulled_changes, 1);
    assert!(ws.layout().draft.selected_item_id.is_none());
    assert!(!ws.is_selected_revisions_vault_locked());
    assert!(ws.selected_revisions().is_empty());
}

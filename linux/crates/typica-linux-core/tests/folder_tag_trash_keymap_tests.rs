use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use typica_keymap::{CommandId, KeyCode, KeyEvent, KeymapError, KeymapMode, Modifiers};
use typica_linux_core::{
    ImeCoordinator, InMemoryKeyring, KEYMAP_MODE_CONFIG_KEY, KEYMAP_OVERRIDES_CONFIG_KEY,
    LinuxCoreError, LinuxFolderPatch, LinuxItemCreate, LinuxKeymapController, LinuxWorkspaceState,
    SecretKeyring,
};
use typica_model::{AiIndexPolicy, ConfigEntry, ItemKind, SyncEntityType, SyncOp};
use typica_storage::Storage;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    body: String,
}

#[derive(Debug, Clone)]
struct MockHttpResponse {
    status: u16,
    body: String,
}

impl MockHttpResponse {
    fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

type RouteHandler = Arc<
    dyn Fn(
            RecordedRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MockHttpResponse> + Send>>
        + Send
        + Sync,
>;

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    ws_events: Arc<Mutex<VecDeque<String>>>,
    shutdown: Arc<Notify>,
    handle: Option<std::thread::JoinHandle<()>>,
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

impl MockServer {
    fn start<F, Fut>(handler: F) -> Self
    where
        F: Fn(RecordedRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = MockHttpResponse> + Send + 'static,
    {
        let route_handler: RouteHandler = Arc::new(move |req| Box::pin(handler(req)));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let ws_events = Arc::new(Mutex::new(VecDeque::new()));
        let shutdown = Arc::new(Notify::new());

        let (port_tx, port_rx) = std::sync::mpsc::channel();
        let reqs_bg = requests.clone();
        let ws_bg = ws_events.clone();
        let shutdown_bg = shutdown.clone();

        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind mock server");
                let port = listener.local_addr().expect("local addr").port();
                port_tx.send(port).expect("send port");

                loop {
                    tokio::select! {
                        _ = shutdown_bg.notified() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else {
                                break;
                            };
                            let h = route_handler.clone();
                            let r = reqs_bg.clone();
                            let w = ws_bg.clone();
                            tokio::spawn(async move {
                                let _ = handle_mock_connection(stream, h, r, w).await;
                            });
                        }
                    }
                }
            });
        });

        let port = port_rx.recv().expect("receive port");
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            requests,
            ws_events,
            shutdown,
            handle: Some(handle),
        }
    }

    fn queue_ws_event(&self, event: serde_json::Value) {
        self.ws_events
            .lock()
            .expect("ws events lock")
            .push_back(event.to_string());
    }

    fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

async fn handle_mock_connection(
    mut stream: TcpStream,
    handler: RouteHandler,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    ws_events: Arc<Mutex<VecDeque<String>>>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or(raw_target)
        .to_string();

    let mut content_length = 0usize;
    let mut ws_key: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = Some(v.trim().to_string());
            }
        }
    }

    if path == "/v1/sync/ws"
        && let Some(key) = ws_key
    {
        let accept = mock_ws_accept(&key);
        let upgrade = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(upgrade.as_bytes()).await?;
        loop {
            let next_msg = ws_events.lock().expect("ws lock").pop_front();
            if let Some(msg) = next_msg {
                let frame = mock_ws_encode_frame(0x1, msg.as_bytes());
                if stream.write_all(&frame).await.is_err() {
                    break;
                }
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let ping = mock_ws_encode_frame(0x9, b"hb");
                if stream.write_all(&ping).await.is_err() {
                    break;
                }
            }
        }
        return Ok(());
    }

    while buf.len() < header_end + content_length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &buf[header_end..buf.len().min(header_end + content_length)];
    let body = String::from_utf8_lossy(body_bytes).to_string();
    let rec = RecordedRequest { method, path, body };
    requests.lock().expect("requests lock").push(rec.clone());
    let resp = handler(rec).await;
    let payload = format!(
        "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp.status,
        resp.body.len(),
        resp.body
    );
    stream.write_all(payload.as_bytes()).await?;
    Ok(())
}

fn open_test_workspace() -> (TempDir, std::path::PathBuf, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");
    ws.bootstrap_cold_start(50).expect("cold start");
    (dir, db_path, ws)
}

#[test]
fn folder_patch_move_ai_policy_vault_isolation_and_delete_work() {
    let (_dir, db_path, mut ws) = open_test_workspace();
    ws.setup_vault("folder-vault-pass").expect("setup vault");

    let parent = ws
        .create_folder("Engineering", None, false)
        .expect("parent folder");
    let child = ws
        .create_folder("Architecture", None, false)
        .expect("child folder");
    let vault = ws.create_folder("Vault", None, true).expect("vault folder");

    let updated = ws
        .update_folder(
            &child.id,
            LinuxFolderPatch {
                name: Some("  Systems Architecture  ".to_string()),
                parent_id: Some(parent.id.clone()),
                ai_index_policy: Some(AiIndexPolicy::Disabled),
                ..Default::default()
            },
        )
        .expect("update folder");
    assert_eq!(updated.name, "Systems Architecture");
    assert_eq!(updated.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(updated.ai_index_policy, AiIndexPolicy::Disabled);

    let cleared = ws
        .update_folder(
            &child.id,
            LinuxFolderPatch {
                clear_parent: true,
                ai_index_policy: Some(AiIndexPolicy::Enabled),
                ..Default::default()
            },
        )
        .expect("clear parent");
    assert_eq!(cleared.parent_id, None);
    assert_eq!(cleared.ai_index_policy, AiIndexPolicy::Enabled);

    let plain_note = ws
        .create_item(LinuxItemCreate {
            title: "Plain Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Unencrypted text".to_string()),
            folder_id: Some(child.id.clone()),
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create plain item");

    let vault_move_err = ws
        .update_folder(
            &child.id,
            LinuxFolderPatch {
                parent_id: Some(vault.id.clone()),
                ..Default::default()
            },
        )
        .expect_err("cannot move folder with unencrypted items into vault");
    assert!(matches!(vault_move_err, LinuxCoreError::InvalidInput(_)));

    let empty_non_vault = ws
        .create_folder("Empty", None, false)
        .expect("empty folder");
    let moved_empty = ws
        .update_folder(
            &empty_non_vault.id,
            LinuxFolderPatch {
                parent_id: Some(vault.id.clone()),
                ..Default::default()
            },
        )
        .expect("empty folder can move under vault");
    assert_eq!(moved_empty.parent_id.as_deref(), Some(vault.id.as_str()));

    ws.select_folder(Some(child.id.clone()))
        .expect("select child");
    assert_eq!(ws.items().len(), 1);
    assert_eq!(ws.items()[0].id, plain_note.item.id);

    ws.delete_folder(&child.id, false).expect("soft delete");
    assert!(ws.filter().folder_id.is_none());
    assert!(!ws.folders().iter().any(|f| f.id == child.id));
    assert!(
        ws.list_folders(None, true)
            .expect("include deleted folders")
            .iter()
            .any(|f| f.id == child.id && f.deleted_at.is_some())
    );

    ws.delete_folder(&child.id, true).expect("permanent delete");
    assert!(
        !ws.list_folders(None, true)
            .expect("after permanent delete")
            .iter()
            .any(|f| f.id == child.id)
    );

    let storage = Storage::open(&db_path).expect("reopen storage");
    let outbox = storage.peek_outbox(50, i64::MAX).expect("outbox");
    assert!(
        outbox.iter().any(|m| {
            m.entity_type == SyncEntityType::Folder
                && m.entity_id.as_deref() == Some(child.id.as_str())
                && m.op == SyncOp::Upsert
        }),
        "folder upsert should be in outbox"
    );
    assert!(
        outbox.iter().any(|m| {
            m.entity_type == SyncEntityType::Folder
                && m.entity_id.as_deref() == Some(child.id.as_str())
                && m.op == SyncOp::Delete
                && m.permanent
        }),
        "folder permanent delete should be in outbox"
    );
}

#[test]
fn tag_create_delete_and_item_tag_assignment_work_for_standard_and_vault_items() {
    let (_dir, db_path, mut ws) = open_test_workspace();
    ws.setup_vault("tag-vault-pass").expect("setup vault");
    let vault = ws.create_folder("Vault", None, true).expect("vault folder");

    let alpha = ws
        .create_tag("research/llm", Some("#2563eb"))
        .expect("create tag");
    let beta = ws.create_tag("linux", None).expect("create linux tag");

    let note = ws
        .create_item(LinuxItemCreate {
            title: "Tagged Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("GTK4 workspace notes".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![alpha.name.clone()],
            encrypt: false,
        })
        .expect("create note");

    let updated = ws
        .set_item_tags(
            &note.item.id,
            note.item.revision,
            vec![beta.name.clone(), "gtk4".to_string()],
            "owner",
        )
        .expect("assign item tags");
    let assigned_names: Vec<&str> = updated.tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(assigned_names, vec!["gtk4", "linux"]);
    assert!(ws.tags().iter().any(|t| t.name == "gtk4"));

    let secret = ws
        .create_item(LinuxItemCreate {
            title: "Vault Tagged".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Encrypted body".to_string()),
            folder_id: Some(vault.id),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");
    let secret_updated = ws
        .set_item_tags(
            &secret.item.id,
            secret.item.revision,
            vec!["secret-tag".to_string()],
            "owner",
        )
        .expect("assign vault item tag");
    assert_eq!(secret_updated.tags.len(), 1);
    assert_eq!(secret_updated.tags[0].name, "secret-tag");

    ws.select_tag(Some("linux".to_string()))
        .expect("select linux tag");
    assert_eq!(ws.items().len(), 1);
    assert_eq!(ws.items()[0].id, note.item.id);

    ws.delete_tag(&beta.id, false).expect("soft delete tag");
    assert!(ws.filter().tag_name.is_none());
    assert!(!ws.tags().iter().any(|t| t.id == beta.id));
    assert!(
        ws.list_tags(None, true)
            .expect("list deleted tags")
            .iter()
            .any(|t| t.id == beta.id && t.deleted_at.is_some())
    );

    let revived = ws
        .set_item_tags(
            &note.item.id,
            updated.item.revision,
            vec!["linux".to_string()],
            "owner",
        )
        .expect("revive soft-deleted tag via assignment");
    assert_eq!(revived.tags.len(), 1);
    assert_eq!(revived.tags[0].name, "linux");
    assert!(ws.tags().iter().any(|t| t.id == beta.id));

    ws.delete_tag(&alpha.id, true)
        .expect("permanent delete tag");
    assert!(
        !ws.list_tags(None, true)
            .expect("list tags after permanent delete")
            .iter()
            .any(|t| t.id == alpha.id)
    );

    let storage = Storage::open(&db_path).expect("reopen storage");
    let outbox = storage.peek_outbox(50, i64::MAX).expect("outbox");
    assert!(outbox.iter().any(|m| {
        m.entity_type == SyncEntityType::Tag
            && m.entity_id.as_deref() == Some(alpha.id.as_str())
            && m.op == SyncOp::Delete
            && m.permanent
    }));
}

#[test]
fn trash_listing_restore_and_permanent_purge_work() {
    let (_dir, db_path, mut ws) = open_test_workspace();

    let keep = ws
        .create_item(LinuxItemCreate {
            title: "Active Item".to_string(),
            kind: ItemKind::Plaintext,
            content_inline: Some("Stay active".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create keep");
    let trash_me = ws
        .create_item(LinuxItemCreate {
            title: "Trash Candidate".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Delete me".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create trash candidate");

    ws.delete_item(&trash_me.item.id, false, "owner")
        .expect("soft delete item");
    assert_eq!(ws.items().len(), 1);
    assert_eq!(ws.items()[0].id, keep.item.id);

    let all_including_deleted = ws.list_items(true, 100, 0).expect("include deleted");
    assert_eq!(all_including_deleted.len(), 2);

    ws.select_trash().expect("select trash view");
    assert!(ws.filter().trash_only);
    assert!(ws.filter().include_deleted);
    assert_eq!(ws.items().len(), 1);
    assert_eq!(ws.items()[0].id, trash_me.item.id);
    assert!(ws.items()[0].deleted_at.is_some());

    let restored = ws
        .restore_item_from_trash(&trash_me.item.id, "owner")
        .expect("restore from trash");
    assert!(restored.item.deleted_at.is_none());
    assert!(ws.items().is_empty());

    ws.select_folder(None).expect("back to all items");
    assert_eq!(ws.items().len(), 2);

    ws.delete_item(&trash_me.item.id, false, "owner")
        .expect("soft delete again");
    ws.select_trash().expect("trash view");
    assert_eq!(ws.items().len(), 1);

    ws.delete_item(&trash_me.item.id, true, "owner")
        .expect("permanent purge");
    assert!(ws.items().is_empty());
    assert!(ws.list_trash_items().expect("trash list").is_empty());
    assert!(
        ws.get_item(&trash_me.item.id)
            .expect("get purged")
            .is_none()
    );

    let storage = Storage::open(&db_path).expect("reopen storage");
    let outbox = storage.peek_outbox(50, i64::MAX).expect("outbox");
    assert!(outbox.iter().any(|m| {
        m.entity_type == SyncEntityType::Item
            && m.entity_id.as_deref() == Some(trash_me.item.id.as_str())
            && m.op == SyncOp::Delete
            && m.permanent
    }));
}

#[test]
fn synced_keymap_mode_and_overrides_apply_live_across_save_conflict_offline_and_sync() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let store = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, ConfigEntry>::new(),
    ));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<MockHttpResponse>::new()));
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        async move {
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                if req.method == "GET" {
                    let guard = store_inner.lock().expect("store lock");
                    if let Some(entry) = guard.get(key) {
                        return MockHttpResponse::json(200, serde_json::to_string(entry).unwrap());
                    }
                    return MockHttpResponse::json(
                        404,
                        json!({ "error": "not found" }).to_string(),
                    );
                }
                if req.method == "PUT" {
                    let body_val: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let base_rev = body_val.get("base_revision").and_then(|v| v.as_u64());
                    let value = body_val.get("value").cloned().unwrap_or(json!(null));
                    let mut guard = store_inner.lock().expect("store lock");
                    let current_rev = guard.get(key).map(|e| e.revision);
                    if current_rev != base_rev {
                        return MockHttpResponse::json(
                            409,
                            json!({
                                "error": "config revision conflict",
                                "base_revision": base_rev,
                                "current_revision": current_rev
                            })
                            .to_string(),
                        );
                    }
                    let next_rev = current_rev.unwrap_or(0) + 1;
                    let entry = ConfigEntry {
                        key: key.to_string(),
                        value,
                        revision: next_rev,
                        updated_at: 1_700_000_010_000 + next_rev as i64,
                    };
                    guard.insert(key.to_string(), entry.clone());
                    return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                }
            }
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                return deltas_inner
                    .lock()
                    .expect("deltas lock")
                    .pop_front()
                    .unwrap_or_else(|| {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "since_seq": 0,
                                "latest_seq": 0,
                                "has_more": false,
                                "entries": [],
                                "entities": {
                                    "items": [],
                                    "folders": [],
                                    "tags": [],
                                    "config": []
                                }
                            })
                            .to_string(),
                        )
                    });
            }
            if req.method == "POST" && req.path == "/v1/sync/push" {
                return MockHttpResponse::json(200, json!({ "results": [] }).to_string());
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    let overrides_v1 = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+b", "command": "nav.toggle_sidebar" }
        ],
        "presets": {
            "default": { "bindings": [] },
            "vim": {
                "bindings": [],
                "normal": [
                    { "keys": "g s", "command": "item.save" }
                ],
                "insert": [],
                "visual": [],
                "visual_line": [],
                "command": []
            },
            "emacs": { "bindings": [] }
        }
    })
    .to_string();

    {
        let mut ws =
            LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
                .expect("open");
        ws.bootstrap_cold_start(50).expect("cold start");
        ws.configure_sync(&server.base_url, Some("tok-keymap".to_string()))
            .expect("configure sync");

        let invalid_err = ws
            .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, "{not-valid-json", None)
            .expect_err("invalid keymap overrides rejected");
        assert!(matches!(
            invalid_err,
            LinuxCoreError::InvalidInput(_) | LinuxCoreError::Keymap(_)
        ));

        let saved_mode = ws
            .put_remote_config(KEYMAP_MODE_CONFIG_KEY, "\"vim\"", None)
            .expect("put keymap.mode");
        assert!(!saved_mode.is_local_fallback);
        assert_eq!(saved_mode.entry.revision, 1);
        assert_eq!(ws.keymap_mode(), KeymapMode::Vim);

        let saved_overrides = ws
            .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &overrides_v1, None)
            .expect("put keymap.overrides");
        assert!(!saved_overrides.is_local_fallback);
        assert_eq!(saved_overrides.entry.revision, 1);
        assert!(ws.keymap_overrides_json().is_some());

        let mut controller =
            LinuxKeymapController::new(KeymapMode::Default, ImeCoordinator::system_default());
        assert!(matches!(
            controller.apply_synced_config(ws.keymap_mode(), ws.keymap_overrides_json()),
            Err(LinuxCoreError::Keymap(
                KeymapError::SensitiveCommandRequiresApproval(_)
            ))
        ));
        assert!(ws.is_active_keymap_overrides_locally_approved());
        controller
            .apply_synced_config_with_approval(
                ws.keymap_mode(),
                ws.keymap_overrides_json(),
                ws.is_active_keymap_overrides_locally_approved(),
            )
            .expect("apply synced keymap config");
        assert_eq!(controller.mode(), KeymapMode::Vim);

        let ctrl_b = controller.handle_key(KeyEvent::new(
            KeyCode::Char('b'),
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(ctrl_b.commands.len(), 1);
        assert_eq!(ctrl_b.commands[0].command, CommandId::NavToggleSidebar);

        let g_step = controller.handle_key(KeyEvent::new(KeyCode::Char('g'), Modifiers::NONE));
        assert!(g_step.consumed);
        let s_step = controller.handle_key(KeyEvent::new(KeyCode::Char('s'), Modifiers::NONE));
        assert_eq!(s_step.commands.len(), 1);
        assert_eq!(s_step.commands[0].command, CommandId::ItemSave);

        let overrides_remote_v2 = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+y", "command": "nav.toggle_inspector" }
            ],
            "presets": {}
        });
        store.lock().expect("store lock").insert(
            KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            ConfigEntry {
                key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
                value: overrides_remote_v2,
                revision: 2,
                updated_at: 1_700_000_020_000,
            },
        );

        let conflict_err = ws
            .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &overrides_v1, Some(1))
            .expect_err("stale base_revision triggers 409 conflict");
        assert!(matches!(conflict_err, LinuxCoreError::Conflict(_)));
        let conflict = ws
            .config_state()
            .config_conflict
            .as_ref()
            .expect("config conflict surfaced");
        assert_eq!(conflict.key, KEYMAP_OVERRIDES_CONFIG_KEY);
        assert_eq!(conflict.base_revision, Some(1));
        assert_eq!(conflict.current_revision, Some(2));

        let reloaded = ws
            .get_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY)
            .expect("reload latest overrides");
        assert_eq!(reloaded.entry.as_ref().map(|e| e.revision), Some(2));
        controller
            .apply_synced_config(ws.keymap_mode(), ws.keymap_overrides_json())
            .expect("reload controller after conflict resolution");
        let ctrl_y = controller.handle_key(KeyEvent::new(
            KeyCode::Char('y'),
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(ctrl_y.commands.len(), 1);
        assert_eq!(ctrl_y.commands[0].command, CommandId::NavToggleInspector);

        let watch_overrides = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+m", "command": "nav.command_palette" }
            ],
            "presets": {}
        });
        pending_deltas
            .lock()
            .expect("deltas lock")
            .push_back(MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": 2,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 1,
                            "entity_type": "config",
                            "entity_id": KEYMAP_MODE_CONFIG_KEY,
                            "op": "upsert",
                            "created_at": 1_700_000_030_000_i64,
                            "payload": null
                        },
                        {
                            "seq": 2,
                            "entity_type": "config",
                            "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
                            "op": "upsert",
                            "created_at": 1_700_000_030_001_i64,
                            "payload": null
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": [
                            {
                                "key": KEYMAP_MODE_CONFIG_KEY,
                                "value": "emacs",
                                "revision": 2,
                                "updated_at": 1_700_000_030_000_i64
                            },
                            {
                                "key": KEYMAP_OVERRIDES_CONFIG_KEY,
                                "value": watch_overrides,
                                "revision": 3,
                                "updated_at": 1_700_000_030_001_i64
                            }
                        ]
                    }
                })
                .to_string(),
            ));
        server.queue_ws_event(json!({
            "seq": 2,
            "entity_type": "config",
            "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
            "op": "upsert"
        }));

        let watch_rep = ws
            .watch_sync_once(Some(1), Some(5), true)
            .expect("watch sync");
        assert!(watch_rep.pulls_run >= 1);
        assert_eq!(ws.keymap_mode(), KeymapMode::Emacs);

        controller
            .apply_synced_config(ws.keymap_mode(), ws.keymap_overrides_json())
            .expect("apply watched keymap config");
        assert_eq!(controller.mode(), KeymapMode::Emacs);
        let ctrl_m = controller.handle_key(KeyEvent::new(
            KeyCode::Char('m'),
            Modifiers {
                ctrl: true,
                alt: false,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(ctrl_m.commands.len(), 1);
        assert_eq!(ctrl_m.commands[0].command, CommandId::NavCommandPalette);

        ws.configure_sync("http://127.0.0.1:9", Some("tok-offline".to_string()))
            .expect("point sync at unreachable port");
        let offline_mode = ws
            .put_remote_config(KEYMAP_MODE_CONFIG_KEY, "\"default\"", Some(2))
            .expect("offline fallback save mode");
        assert!(offline_mode.is_local_fallback);
        assert_eq!(ws.keymap_mode(), KeymapMode::Default);
    }

    let reqs = server.recorded_requests();
    assert!(
        reqs.iter()
            .any(|r| r.method == "PUT" && r.path == "/v1/config/keymap.mode")
    );
    assert!(
        reqs.iter()
            .any(|r| r.method == "PUT" && r.path == "/v1/config/keymap.overrides")
    );
    assert!(
        reqs.iter()
            .any(|r| r.method == "GET" && r.path == "/v1/config/keymap.overrides")
    );

    let mut reopened =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("reopen");
    let snap = reopened.bootstrap_cold_start(50).expect("cold start");
    assert_eq!(snap.keymap_mode, KeymapMode::Default);
    assert!(snap.keymap_overrides_json.is_some());

    let mut startup_controller =
        LinuxKeymapController::new(snap.keymap_mode, ImeCoordinator::system_default());
    startup_controller
        .apply_synced_config(snap.keymap_mode, snap.keymap_overrides_json.as_deref())
        .expect("apply startup keymap");
    let ctrl_m_startup = startup_controller.handle_key(KeyEvent::new(
        KeyCode::Char('m'),
        Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
        },
    ));
    assert_eq!(ctrl_m_startup.commands.len(), 1);
    assert_eq!(
        ctrl_m_startup.commands[0].command,
        CommandId::NavCommandPalette
    );
}

#[test]
fn synced_trash_item_restores_without_local_revision_and_enqueues_upsert() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let remote_id = "remote-trashed-item-1";

    let server_item = Arc::new(Mutex::new(json!({
        "id": remote_id,
        "folder_id": null,
        "kind": "markdown",
        "mime_type": "text/markdown",
        "title": "Remotely Trashed Note",
        "content_inline": "Restorable body",
        "blob_sha256": null,
        "encryption_mode": "none",
        "encryption_meta": null,
        "ai_index_status": "pending",
        "byte_size": 15,
        "metadata": {},
        "pinned": false,
        "revision": 4,
        "created_at": 1000,
        "updated_at": 3000,
        "deleted_at": 3000,
        "tags": [],
        "backlinks": [],
        "outgoing_links": []
    })));
    let server_seq = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let server_item_handler = Arc::clone(&server_item);
    let server_seq_handler = Arc::clone(&server_seq);

    let server = MockServer::start(move |req: RecordedRequest| {
        let path = req.path.split('?').next().unwrap_or(&req.path).to_string();
        let query = req.path.split('?').nth(1).unwrap_or("").to_string();
        let item_state = Arc::clone(&server_item_handler);
        let seq_state = Arc::clone(&server_seq_handler);
        async move {
            if req.method == "GET" && path == "/v1/sync/delta" {
                let since_seq: u64 = query
                    .split('&')
                    .find_map(|p| p.strip_prefix("since_seq="))
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let latest_seq = seq_state.load(std::sync::atomic::Ordering::SeqCst);
                let snapshot = item_state.lock().expect("item lock").clone();
                if since_seq >= latest_seq {
                    return MockHttpResponse::json(
                        200,
                        json!({
                            "since_seq": since_seq,
                            "latest_seq": latest_seq,
                            "has_more": false,
                            "entries": [],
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
                return MockHttpResponse::json(
                    200,
                    json!({
                        "since_seq": since_seq,
                        "latest_seq": latest_seq,
                        "has_more": false,
                        "entries": [
                            {
                                "seq": latest_seq,
                                "entity_type": "item",
                                "entity_id": remote_id,
                                "op": "upsert",
                                "payload": null,
                                "created_at": 3000
                            }
                        ],
                        "entities": {
                            "items": [snapshot],
                            "folders": [],
                            "tags": [],
                            "config": []
                        }
                    })
                    .to_string(),
                );
            }
            if req.method == "POST" && path == "/v1/sync/push" {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).expect("sync push json");
                let mutations = parsed["mutations"].as_array().expect("mutations array");
                let mut results = Vec::with_capacity(mutations.len());
                let mut latest_seq = seq_state.load(std::sync::atomic::Ordering::SeqCst);
                for m in mutations {
                    let seq = seq_state.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    latest_seq = latest_seq.max(seq);
                    if m["entity_id"].as_str() == Some(remote_id)
                        && m["op"].as_str() == Some("upsert")
                    {
                        let mut item_guard = item_state.lock().expect("item lock");
                        let cleared = m["data"]
                            .as_object()
                            .and_then(|d| d.get("deleted_at"))
                            .is_some_and(serde_json::Value::is_null);
                        if cleared {
                            item_guard["deleted_at"] = serde_json::Value::Null;
                        }
                        let next_rev = item_guard["revision"].as_u64().unwrap_or(0) + 1;
                        item_guard["revision"] = serde_json::Value::from(next_rev);
                    }
                    let rev = item_state.lock().expect("item lock")["revision"]
                        .as_u64()
                        .unwrap_or(1);
                    results.push(json!({
                        "client_mutation_id": m["client_mutation_id"],
                        "status": "applied",
                        "replayed": false,
                        "entity_type": m["entity_type"],
                        "entity_id": m["entity_id"].as_str().unwrap_or(""),
                        "op": m["op"],
                        "seq": seq,
                        "revision": rev
                    }));
                }
                return MockHttpResponse::json(
                    200,
                    json!({
                        "results": results,
                        "conflicts": [],
                        "latest_seq": latest_seq
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    let mut ws = LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("open workspace");
    ws.bootstrap_cold_start(50).expect("bootstrap");
    ws.configure_sync(&server.base_url, Some("tok-sync-trash".to_string()))
        .expect("configure sync");
    let report = ws.pull_now().expect("pull remote trashed item");
    assert_eq!(report.pulled_changes, 1);

    assert!(
        ws.list_item_revisions(remote_id)
            .expect("list revisions")
            .is_empty()
    );
    let trash = ws.list_trash_items().expect("list trash");
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].id, remote_id);
    assert!(trash[0].deleted_at.is_some());

    let restored = ws
        .restore_item_from_trash(remote_id, "owner")
        .expect("restore synced trash item without local revision");
    assert!(restored.item.deleted_at.is_none());
    assert_eq!(restored.item.revision, 5);
    assert_eq!(restored.item.title, "Remotely Trashed Note");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Restorable body")
    );
    assert!(
        ws.list_trash_items()
            .expect("trash empty after restore")
            .is_empty()
    );

    {
        let storage = Storage::open(&db_path).expect("reopen storage");
        let outbox = storage.peek_outbox(50, i64::MAX).expect("peek outbox");
        let restore_mut = outbox
            .iter()
            .find(|m| {
                m.entity_type == SyncEntityType::Item
                    && m.entity_id.as_deref() == Some(remote_id)
                    && m.op == SyncOp::Upsert
                    && m.base_revision == Some(4)
            })
            .expect("restore outbox mutation");
        let data_obj = restore_mut
            .data
            .as_ref()
            .and_then(|d| d.as_object())
            .expect("outbox data object");
        assert_eq!(data_obj.get("deleted_at"), Some(&serde_json::Value::Null));
    }

    let push_report = ws.push_now().expect("push restore mutation");
    assert_eq!(push_report.pushed_acked, 1);
    assert!(
        server_item.lock().expect("item lock")["deleted_at"].is_null(),
        "server tombstone must be cleared"
    );

    let reconcile_report = ws.pull_now().expect("pull after restore push");
    assert_eq!(reconcile_report.pulled_changes, 1);
    assert!(
        ws.list_trash_items()
            .expect("trash stays empty after reconcile")
            .is_empty()
    );
    let post_pull = ws
        .get_item(remote_id)
        .expect("get restored item after pull")
        .expect("item still exists");
    assert!(post_pull.item.deleted_at.is_none());
    assert_eq!(post_pull.item.revision, 5);
}

#[test]
fn remote_sensitive_keymap_overrides_require_local_approval_and_preserve_prior_overrides() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let store = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, ConfigEntry>::new(),
    ));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<MockHttpResponse>::new()));
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        async move {
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                if req.method == "GET" {
                    let guard = store_inner.lock().expect("store lock");
                    if let Some(entry) = guard.get(key) {
                        return MockHttpResponse::json(200, serde_json::to_string(entry).unwrap());
                    }
                    return MockHttpResponse::json(
                        404,
                        json!({ "error": "not found" }).to_string(),
                    );
                }
                if req.method == "PUT" {
                    let body_val: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let base_rev = body_val.get("base_revision").and_then(|v| v.as_u64());
                    let value = body_val.get("value").cloned().unwrap_or(json!(null));
                    let mut guard = store_inner.lock().expect("store lock");
                    let current_rev = guard.get(key).map(|e| e.revision);
                    if current_rev != base_rev {
                        return MockHttpResponse::json(
                            409,
                            json!({
                                "error": "config revision conflict",
                                "base_revision": base_rev,
                                "current_revision": current_rev
                            })
                            .to_string(),
                        );
                    }
                    let next_rev = current_rev.unwrap_or(0) + 1;
                    let entry = ConfigEntry {
                        key: key.to_string(),
                        value,
                        revision: next_rev,
                        updated_at: 1_700_000_100_000 + next_rev as i64,
                    };
                    guard.insert(key.to_string(), entry.clone());
                    return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                }
            }
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                return deltas_inner
                    .lock()
                    .expect("deltas lock")
                    .pop_front()
                    .unwrap_or_else(|| {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "since_seq": 0,
                                "latest_seq": 0,
                                "has_more": false,
                                "entries": [],
                                "entities": {
                                    "items": [],
                                    "folders": [],
                                    "tags": [],
                                    "config": []
                                }
                            })
                            .to_string(),
                        )
                    });
            }
            if req.method == "POST" && req.path == "/v1/sync/push" {
                return MockHttpResponse::json(200, json!({ "results": [] }).to_string());
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    let local_baseline = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            {
                "keys": "Ctrl+Alt+b",
                "command": "editor.insert_link",
                "args": { "text": "Local", "url": "https://local.example" }
            },
            { "keys": "Ctrl+Alt+s", "command": "item.save" }
        ],
        "presets": {}
    })
    .to_string();

    let baseline_saved_json;
    {
        let mut ws =
            LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
                .expect("open");
        ws.bootstrap_cold_start(50).expect("cold start");
        ws.set_local_pin("4321").expect("set pin");
        ws.configure_sync(&server.base_url, Some("tok-keymap-approval".to_string()))
            .expect("configure sync");

        let saved_local = ws
            .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &local_baseline, None)
            .expect("local sensitive override saves immediately");
        assert_eq!(saved_local.entry.revision, 1);
        assert!(ws.pending_remote_keymap_overrides().is_none());
        assert!(ws.is_active_keymap_overrides_locally_approved());
        baseline_saved_json = ws
            .keymap_overrides_json()
            .expect("active baseline overrides")
            .to_string();

        let mut controller =
            LinuxKeymapController::new(KeymapMode::Default, ImeCoordinator::system_default());
        assert!(matches!(
            controller.set_remote_overrides_json(&baseline_saved_json, false),
            Err(LinuxCoreError::Keymap(
                KeymapError::SensitiveCommandRequiresApproval(_)
            ))
        ));
        controller
            .apply_synced_config_with_approval(
                ws.keymap_mode(),
                ws.keymap_overrides_json(),
                ws.is_active_keymap_overrides_locally_approved(),
            )
            .expect("locally approved baseline activates");

        let save_hit = controller.handle_key(KeyEvent::new(
            KeyCode::Char('s'),
            Modifiers {
                ctrl: true,
                alt: true,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(save_hit.commands.len(), 1);
        assert_eq!(save_hit.commands[0].command, CommandId::ItemSave);

        let remote_v5 = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+Alt+d", "command": "item.delete" },
                { "keys": "Ctrl+Alt+l", "command": "app.lock_vault" }
            ],
            "presets": {}
        });
        store.lock().expect("store lock").insert(
            KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            ConfigEntry {
                key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
                value: remote_v5,
                revision: 5,
                updated_at: 5_000,
            },
        );

        ws.get_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY)
            .expect("fetch remote rev 5");
        let pending_v5 = ws
            .pending_remote_keymap_overrides()
            .expect("remote sensitive override rev 5 must be held pending")
            .clone();
        assert_eq!(pending_v5.revision, 5);
        assert_eq!(
            pending_v5.sensitive_commands,
            vec!["item.delete".to_string(), "app.lock_vault".to_string()]
        );
        assert_eq!(
            ws.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        controller
            .apply_synced_config_with_approval(
                ws.keymap_mode(),
                ws.keymap_overrides_json(),
                ws.is_active_keymap_overrides_locally_approved(),
            )
            .expect("baseline remains active");
        let blocked_delete = controller.handle_key(KeyEvent::new(
            KeyCode::Char('d'),
            Modifiers {
                ctrl: true,
                alt: true,
                shift: false,
                meta: false,
            },
        ));
        assert!(blocked_delete.commands.is_empty());
        let preserved_link = controller.handle_key(KeyEvent::new(
            KeyCode::Char('b'),
            Modifiers {
                ctrl: true,
                alt: true,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(preserved_link.commands.len(), 1);
        assert_eq!(
            preserved_link.commands[0].command,
            CommandId::EditorInsertLink
        );

        let rejected = ws
            .reject_pending_remote_keymap_overrides()
            .expect("reject rev 5")
            .expect("pending present");
        assert_eq!(rejected.revision, 5);
        assert!(ws.pending_remote_keymap_overrides().is_none());
        assert_eq!(
            ws.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        ws.get_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY)
            .expect("re-fetch rejected rev 5");
        assert!(ws.pending_remote_keymap_overrides().is_none());
        assert_eq!(
            ws.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );
    }

    {
        let mut reopened =
            LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring.clone())
                .expect("reopen");
        reopened.bootstrap_cold_start(50).expect("cold start");
        assert!(reopened.unlock_app_with_pin("4321").expect("unlock pin"));
        assert!(reopened.pending_remote_keymap_overrides().is_none());
        assert_eq!(
            reopened.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        reopened
            .configure_sync(&server.base_url, Some("tok-keymap-approval".to_string()))
            .expect("configure sync");

        let remote_v6 = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+Alt+r", "command": "sync.trigger" }
            ],
            "presets": {}
        });
        store.lock().expect("store lock").insert(
            KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            ConfigEntry {
                key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
                value: remote_v6.clone(),
                revision: 6,
                updated_at: 6_000,
            },
        );
        pending_deltas
            .lock()
            .expect("deltas lock")
            .push_back(MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": 1,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 1,
                            "entity_type": "config",
                            "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
                            "op": "upsert",
                            "created_at": 6_000_i64,
                            "payload": null
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": [
                            {
                                "key": KEYMAP_OVERRIDES_CONFIG_KEY,
                                "value": remote_v6,
                                "revision": 6,
                                "updated_at": 6_000_i64
                            }
                        ]
                    }
                })
                .to_string(),
            ));

        reopened.sync_now().expect("sync rev 6");
        let pending_v6 = reopened
            .pending_remote_keymap_overrides()
            .expect("rev 6 held pending");
        assert_eq!(pending_v6.revision, 6);
        assert_eq!(
            pending_v6.sensitive_commands,
            vec!["sync.trigger".to_string()]
        );
        assert_eq!(
            reopened.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        reopened.lock_app().expect("lock app");
        assert!(reopened.pending_remote_keymap_overrides().is_none());
        assert!(reopened.keymap_overrides_json().is_none());
        assert!(matches!(
            reopened.approve_pending_remote_keymap_overrides(),
            Err(LinuxCoreError::Auth(_))
        ));

        assert!(reopened.unlock_app_with_pin("4321").expect("unlock app"));
        assert_eq!(
            reopened
                .pending_remote_keymap_overrides()
                .map(|p| p.revision),
            Some(6)
        );
        assert_eq!(
            reopened.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        let approved = reopened
            .approve_pending_remote_keymap_overrides()
            .expect("approve rev 6")
            .expect("pending rev 6 approved");
        assert_eq!(approved.revision, 6);
        assert!(reopened.pending_remote_keymap_overrides().is_none());
        assert!(reopened.is_active_keymap_overrides_locally_approved());
        assert_ne!(
            reopened.keymap_overrides_json(),
            Some(baseline_saved_json.as_str())
        );

        let mut controller =
            LinuxKeymapController::new(KeymapMode::Default, ImeCoordinator::system_default());
        controller
            .apply_synced_config_with_approval(
                reopened.keymap_mode(),
                reopened.keymap_overrides_json(),
                reopened.is_active_keymap_overrides_locally_approved(),
            )
            .expect("approved rev 6 activates");
        let sync_hit = controller.handle_key(KeyEvent::new(
            KeyCode::Char('r'),
            Modifiers {
                ctrl: true,
                alt: true,
                shift: false,
                meta: false,
            },
        ));
        assert_eq!(sync_hit.commands.len(), 1);
        assert_eq!(sync_hit.commands[0].command, CommandId::SyncTrigger);

        let remote_v7 = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+Alt+x", "command": "item.export" }
            ],
            "presets": {}
        });
        pending_deltas
            .lock()
            .expect("deltas lock")
            .push_back(MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 1,
                    "latest_seq": 2,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 2,
                            "entity_type": "config",
                            "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
                            "op": "upsert",
                            "created_at": 7_000_i64,
                            "payload": null
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": [
                            {
                                "key": KEYMAP_OVERRIDES_CONFIG_KEY,
                                "value": remote_v7.clone(),
                                "revision": 7,
                                "updated_at": 7_000_i64
                            }
                        ]
                    }
                })
                .to_string(),
            ));
        store.lock().expect("store lock").insert(
            KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            ConfigEntry {
                key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
                value: remote_v7,
                revision: 7,
                updated_at: 7_000,
            },
        );
        server.queue_ws_event(json!({
            "seq": 2,
            "entity_type": "config",
            "entity_id": KEYMAP_OVERRIDES_CONFIG_KEY,
            "op": "upsert"
        }));

        let watch_rep = reopened
            .watch_sync_once(Some(1), Some(5), true)
            .expect("watch rev 7");
        assert!(watch_rep.pulls_run >= 1);
        let pending_v7 = reopened
            .pending_remote_keymap_overrides()
            .expect("rev 7 held pending via watch");
        assert_eq!(pending_v7.revision, 7);
        assert_eq!(
            pending_v7.sensitive_commands,
            vec!["item.export".to_string()]
        );
        assert_eq!(
            reopened.keymap_overrides_json(),
            Some(approved.value_json.as_str())
        );

        let local_bypass = json!({
            "version": 1,
            "imeAutoSwitch": true,
            "disabled": [],
            "global": [
                { "keys": "Ctrl+Alt+n", "command": "item.new" }
            ],
            "presets": {}
        })
        .to_string();
        reopened
            .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &local_bypass, Some(7))
            .expect("local edit bypasses pending remote approval");
        assert!(reopened.pending_remote_keymap_overrides().is_none());
        assert!(reopened.is_active_keymap_overrides_locally_approved());
        assert!(
            reopened
                .keymap_overrides_json()
                .is_some_and(|j| j.contains("item.new"))
        );
    }

    let mut persisted =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("reopen");
    persisted.bootstrap_cold_start(50).expect("cold start");
    assert!(persisted.unlock_app_with_pin("4321").expect("unlock"));
    assert!(persisted.pending_remote_keymap_overrides().is_none());
    assert!(persisted.is_active_keymap_overrides_locally_approved());
    assert!(
        persisted
            .keymap_overrides_json()
            .is_some_and(|j| j.contains("item.new"))
    );
}

#[test]
fn offline_local_keymap_override_syncs_without_reapproval_and_conflict_requires_approval() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());

    let store = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, ConfigEntry>::new(),
    ));
    let store_ref = store.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        async move {
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                if req.method == "GET" {
                    let guard = store_inner.lock().expect("store lock");
                    if let Some(entry) = guard.get(key) {
                        return MockHttpResponse::json(200, serde_json::to_string(entry).unwrap());
                    }
                    return MockHttpResponse::json(
                        404,
                        json!({ "error": "not found" }).to_string(),
                    );
                }
                if req.method == "PUT" {
                    let body_val: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let base_rev = body_val.get("base_revision").and_then(|v| v.as_u64());
                    let value = body_val.get("value").cloned().unwrap_or(json!(null));
                    let mut guard = store_inner.lock().expect("store lock");
                    let current_rev = guard.get(key).map(|e| e.revision);
                    if current_rev != base_rev {
                        return MockHttpResponse::json(
                            409,
                            json!({
                                "error": "config revision conflict",
                                "base_revision": base_rev,
                                "current_revision": current_rev
                            })
                            .to_string(),
                        );
                    }
                    let next_rev = current_rev.unwrap_or(0) + 1;
                    let entry = ConfigEntry {
                        key: key.to_string(),
                        value,
                        revision: next_rev,
                        updated_at: 1_700_000_200_000 + next_rev as i64,
                    };
                    guard.insert(key.to_string(), entry.clone());
                    return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                }
            }
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                return MockHttpResponse::json(
                    200,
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
                    .to_string(),
                );
            }
            if req.method == "POST" && req.path == "/v1/sync/push" {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                let mut results = Vec::new();
                if let Some(mutations) = parsed["mutations"].as_array() {
                    let mut guard = store_inner.lock().expect("store lock");
                    for m in mutations {
                        let entity_id = m["entity_id"].as_str().unwrap_or("");
                        let value = m["data"]["value"].clone();
                        let entry = ConfigEntry {
                            key: entity_id.to_string(),
                            value,
                            revision: 4,
                            updated_at: 1_700_000_250_000,
                        };
                        guard.insert(entity_id.to_string(), entry.clone());
                        results.push(json!({
                            "client_mutation_id": m["client_mutation_id"],
                            "status": "applied",
                            "replayed": false,
                            "entity_type": "config",
                            "entity_id": entity_id,
                            "op": "upsert",
                            "seq": 1,
                            "revision": 4,
                            "entry": entry
                        }));
                    }
                }
                return MockHttpResponse::json(
                    200,
                    json!({ "results": results, "conflicts": [], "latest_seq": 1 }).to_string(),
                );
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    let mut ws =
        LinuxWorkspaceState::open(&db_path, &blobs_dir, 64 * 1024 * 1024, keyring).expect("open");
    ws.bootstrap_cold_start(50).expect("cold start");

    let offline_local = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+Alt+s", "command": "item.save" }
        ],
        "presets": {}
    })
    .to_string();
    let offline_saved = ws
        .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &offline_local, None)
        .expect("offline local save succeeds");
    assert!(offline_saved.is_local_fallback);
    assert!(ws.pending_remote_keymap_overrides().is_none());
    assert!(ws.is_active_keymap_overrides_locally_approved());
    let local_active_json = ws
        .keymap_overrides_json()
        .expect("local active")
        .to_string();

    ws.configure_sync(&server.base_url, Some("tok-offline-keymap".to_string()))
        .expect("configure sync");
    let sync_rep = ws.sync_now().expect("push local override to server");
    assert_eq!(sync_rep.pushed_acked, 1);
    assert!(ws.pending_remote_keymap_overrides().is_none());
    assert!(ws.is_active_keymap_overrides_locally_approved());
    assert_eq!(ws.keymap_overrides_json(), Some(local_active_json.as_str()));

    let server_conflict_sensitive = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+Alt+d", "command": "item.delete" }
        ],
        "presets": {}
    });
    store.lock().expect("store lock").insert(
        KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
        ConfigEntry {
            key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            value: server_conflict_sensitive,
            revision: 9,
            updated_at: 9_000,
        },
    );

    let local_attempt = json!({
        "version": 1,
        "imeAutoSwitch": true,
        "disabled": [],
        "global": [
            { "keys": "Ctrl+Alt+n", "command": "item.new" }
        ],
        "presets": {}
    })
    .to_string();
    let conflict_err = ws
        .put_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY, &local_attempt, Some(4))
        .expect_err("stale base rev triggers 409");
    assert!(matches!(conflict_err, LinuxCoreError::Conflict(_)));

    let pending_conflict = ws
        .pending_remote_keymap_overrides()
        .expect("conflicting server sensitive override must require approval");
    assert_eq!(pending_conflict.revision, 9);
    assert_eq!(
        pending_conflict.sensitive_commands,
        vec!["item.delete".to_string()]
    );
    assert_eq!(ws.keymap_overrides_json(), Some(local_active_json.as_str()));
}

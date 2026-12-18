use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use typica_linux_core::{
    AI_GLOBAL_ENABLED_KEY, ConfigFetchExecution, ConfigSaveExecution, InMemoryKeyring,
    LinuxCoreError, LinuxItemCreate, LinuxWorkspaceState, SecretKeyring,
    validate_config_base_revision_input, validate_config_key,
};
use typica_model::{ConfigEntry, ItemKind};
use typica_sync::SyncError;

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
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_ref = requests.clone();
        let ws_events = Arc::new(Mutex::new(VecDeque::new()));
        let ws_events_ref = ws_events.clone();
        let shutdown = Arc::new(Notify::new());
        let shutdown_ref = shutdown.clone();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let wrapped: RouteHandler = Arc::new(move |req: RecordedRequest| Box::pin(handler(req)));

        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mock server runtime");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind mock listener");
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
                            let req_store = requests_ref.clone();
                            let ws_queue = ws_events_ref.clone();
                            let stop_notify = shutdown_ref.clone();
                            let h = wrapped.clone();
                            tokio::spawn(async move {
                                let (req, headers) = read_http_request(&mut stream).await;
                                req_store.lock().expect("requests lock").push(req.clone());
                                if req.method == "GET"
                                    && req.path == "/v1/sync/ws"
                                    && headers
                                        .get("upgrade")
                                        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
                                    && let Some(ws_key) = headers.get("sec-websocket-key")
                                {
                                    let accept = mock_ws_accept(ws_key);
                                    let handshake = format!(
                                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                                    );
                                    if stream.write_all(handshake.as_bytes()).await.is_err() {
                                        return;
                                    }
                                    let pending_events: Vec<String> = {
                                        let mut g = ws_queue.lock().expect("ws events lock");
                                        g.drain(..).collect()
                                    };
                                    for ev in pending_events {
                                        let frame = mock_ws_encode_frame(0x1, ev.as_bytes());
                                        if stream.write_all(&frame).await.is_err() {
                                            return;
                                        }
                                    }
                                    let mut drain = [0u8; 256];
                                    loop {
                                        tokio::select! {
                                            _ = stop_notify.notified() => break,
                                            n = stream.read(&mut drain) => {
                                                match n {
                                                    Ok(0) | Err(_) => break,
                                                    Ok(_) => {}
                                                }
                                            }
                                        }
                                    }
                                    return;
                                }
                                let resp = h(req).await;
                                let reason = match resp.status {
                                    200 => "OK",
                                    400 => "Bad Request",
                                    401 => "Unauthorized",
                                    403 => "Forbidden",
                                    404 => "Not Found",
                                    409 => "Conflict",
                                    503 => "Service Unavailable",
                                    _ => "Internal Server Error",
                                };
                                let raw = format!(
                                    "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp.status,
                                    reason,
                                    resp.body.len(),
                                    resp.body
                                );
                                let _ = stream.write_all(raw.as_bytes()).await;
                                let _ = stream.shutdown().await;
                            });
                        }
                    }
                }
            });
        });

        let base_url = addr_rx.recv().expect("receive mock server url");
        Self {
            base_url,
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

    fn requests(&self) -> Vec<RecordedRequest> {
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

async fn read_http_request(stream: &mut TcpStream) -> (RecordedRequest, HashMap<String, String>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;
    let mut headers = HashMap::new();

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
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_string();
                    if key == "content-length" {
                        content_length = val.parse::<usize>().unwrap_or(0);
                    }
                    headers.insert(key, val);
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
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, _query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let body_slice = &buf[end..buf.len().min(end + content_length)];
    let body = String::from_utf8_lossy(body_slice).into_owned();
    (RecordedRequest { method, path, body }, headers)
}

fn open_test_workspace() -> (TempDir, LinuxWorkspaceState) {
    let temp = TempDir::new().expect("temp dir");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let workspace = LinuxWorkspaceState::open_in_memory(temp.path().join("blobs"), keyring)
        .expect("open workspace");
    (temp, workspace)
}

#[test]
fn config_key_and_base_revision_validation_rules() {
    assert_eq!(
        validate_config_key("  theme.active  ").unwrap(),
        "theme.active"
    );
    assert!(matches!(
        validate_config_key("   "),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    let too_long = "k".repeat(129);
    assert!(matches!(
        validate_config_key(&too_long),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    assert_eq!(validate_config_base_revision_input("").unwrap(), None);
    assert_eq!(validate_config_base_revision_input("   ").unwrap(), None);
    assert_eq!(
        validate_config_base_revision_input(" 42 ").unwrap(),
        Some(42)
    );
    assert!(matches!(
        validate_config_base_revision_input("0"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        validate_config_base_revision_input("-3"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        validate_config_base_revision_input("abc"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
}

#[test]
fn remote_config_get_put_and_409_conflict_surfacing() {
    let (_temp, mut ws) = open_test_workspace();
    let store = Arc::new(Mutex::new(
        std::collections::BTreeMap::<String, ConfigEntry>::new(),
    ));
    let store_ref = store.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        async move {
            let key = req
                .path
                .strip_prefix("/v1/config/")
                .unwrap_or("")
                .to_string();
            match req.method.as_str() {
                "GET" => {
                    let guard = store_inner.lock().expect("store lock");
                    if let Some(entry) = guard.get(&key) {
                        MockHttpResponse::json(200, serde_json::to_string(entry).unwrap())
                    } else {
                        MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
                    }
                }
                "PUT" => {
                    let payload: serde_json::Value =
                        serde_json::from_str(&req.body).expect("valid json body");
                    let value = payload
                        .get("value")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let base_revision = payload.get("base_revision").and_then(|v| v.as_u64());
                    let mut guard = store_inner.lock().expect("store lock");
                    let existing_rev = guard.get(&key).map(|e| e.revision);
                    if let Some(expected) = base_revision {
                        let actual = existing_rev.unwrap_or(0);
                        if actual != expected {
                            return MockHttpResponse::json(
                                409,
                                json!({
                                    "error": "config revision conflict",
                                    "base_revision": expected,
                                    "current_revision": actual
                                })
                                .to_string(),
                            );
                        }
                    }
                    let next_rev = existing_rev.unwrap_or(0) + 1;
                    let entry = ConfigEntry {
                        key: key.clone(),
                        value,
                        revision: next_rev,
                        updated_at: 1_700_000_000_000 + next_rev as i64,
                    };
                    guard.insert(key, entry.clone());
                    MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap())
                }
                _ => MockHttpResponse::json(404, json!({ "error": "not found" }).to_string()),
            }
        }
    });

    ws.configure_sync(&server.base_url, Some("secret-pat-xyz".to_string()))
        .expect("configure sync");

    let missing = ws
        .get_remote_config("theme.active")
        .expect("missing config get succeeds");
    assert_eq!(missing.entry, None);
    assert!(!missing.is_cached_fallback);

    let created = ws
        .put_remote_config("theme.active", "\"dark\"", None)
        .expect("create remote config");
    assert_eq!(created.entry.key, "theme.active");
    assert_eq!(created.entry.revision, 1);
    assert!(!created.is_local_fallback);
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached config")
            .map(|e| e.revision),
        Some(1)
    );

    store.lock().expect("store lock").insert(
        "theme.active".to_string(),
        ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("high-contrast"),
            revision: 3,
            updated_at: 1_700_000_000_100,
        },
    );

    let conflict_err = ws
        .put_remote_config("theme.active", "\"light\"", Some(1))
        .expect_err("stale base_revision must return conflict");
    assert!(matches!(conflict_err, LinuxCoreError::Conflict(_)));
    let conflict = ws
        .config_state()
        .config_conflict
        .as_ref()
        .expect("conflict notice populated");
    assert_eq!(conflict.key, "theme.active");
    assert_eq!(conflict.base_revision, Some(1));
    assert_eq!(conflict.current_revision, Some(3));
    assert_eq!(
        conflict.current_entry.as_ref().map(|e| e.value.clone()),
        Some(json!("high-contrast"))
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cache refreshed to latest rev on 409")
            .map(|e| (e.revision, e.value)),
        Some((3, json!("high-contrast")))
    );
}

#[test]
fn global_ai_policy_toggle_offline_fallback_and_auth_error_preservation() {
    let (_temp, mut ws) = open_test_workspace();

    let default_policy = ws
        .get_cached_ai_global_enabled()
        .expect("default cached policy");
    assert!(default_policy.enabled);
    assert!(!default_policy.configured);

    let offline_get = ws
        .get_ai_global_enabled()
        .expect("offline get falls back to cached policy");
    assert!(offline_get.policy.enabled);
    assert!(offline_get.is_cached_fallback);

    let offline_set = ws
        .set_ai_global_enabled(false, None)
        .expect("offline set saves locally and enqueues outbox");
    assert!(!offline_set.policy.enabled);
    assert!(offline_set.policy.configured);
    assert_eq!(offline_set.policy.revision, Some(1));
    assert!(offline_set.is_cached_fallback);
    assert!(ws.outbox_pending() >= 1);

    let server_401 = MockServer::start(|_req| async {
        MockHttpResponse::json(
            401,
            json!({ "error": "invalid secret-token-999" }).to_string(),
        )
    });
    ws.configure_sync(&server_401.base_url, Some("secret-token-999".to_string()))
        .expect("configure sync");

    let err_401 = ws
        .set_ai_global_enabled(true, None)
        .expect_err("401 must not fall back to local save");
    assert!(matches!(
        err_401,
        LinuxCoreError::Sync(SyncError::Unauthorized { .. })
    ));
    let err_text = ws
        .config_state()
        .ai_policy_error
        .as_deref()
        .expect("error surfaced");
    assert!(!err_text.contains("secret-token-999"));
    assert!(
        !ws.get_cached_ai_global_enabled()
            .expect("cached policy unchanged after 401")
            .enabled
    );

    let server_503 = MockServer::start(|_req| async {
        MockHttpResponse::json(
            503,
            json!({ "error": "temporarily unavailable" }).to_string(),
        )
    });
    ws.configure_sync(&server_503.base_url, Some("secret-token-999".to_string()))
        .expect("configure sync 503");

    let fallback_get = ws
        .get_ai_global_enabled()
        .expect("transient 503 falls back to cached policy");
    assert!(fallback_get.is_cached_fallback);
    assert!(!fallback_get.policy.enabled);
}

#[test]
fn overlapping_read_vs_write_generations_and_mutation_epoch_guards() {
    let (_temp, mut ws) = open_test_workspace();
    ws.configure_sync("https://example.invalid", Some("tok".to_string()))
        .expect("configure sync");

    let read_runner = ws
        .begin_refresh_ai_global_policy()
        .expect("begin refresh policy");
    let read_ticket = read_runner.ticket().clone();
    assert!(ws.config_state().is_loading_ai_policy);
    assert!(!ws.config_state().is_updating_ai_policy);

    let write_runner = ws
        .begin_set_ai_global_enabled(false, None)
        .expect("begin set policy while read in flight");
    let write_ticket = write_runner.ticket().clone();
    assert!(ws.config_state().is_loading_ai_policy);
    assert!(ws.config_state().is_updating_ai_policy);

    let write_entry = ConfigEntry {
        key: AI_GLOBAL_ENABLED_KEY.to_string(),
        value: json!(false),
        revision: 2,
        updated_at: 200,
    };
    assert!(ws.finish_set_ai_global_enabled(
        &write_ticket,
        Ok(ConfigSaveExecution::SavedRemote(write_entry))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().is_loading_ai_policy);
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(2));

    let stale_read_entry = ConfigEntry {
        key: AI_GLOBAL_ENABLED_KEY.to_string(),
        value: json!(true),
        revision: 1,
        updated_at: 100,
    };
    assert!(!ws.finish_refresh_ai_global_policy(
        &read_ticket,
        Ok(ConfigFetchExecution::Remote(Some(stale_read_entry)))
    ));
    assert!(
        !ws.config_state().is_loading_ai_policy,
        "overlapping write must not strand loading flag"
    );
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("cache not overwritten by stale read")
            .revision,
        Some(2)
    );

    let read2 = ws.begin_refresh_ai_global_policy().expect("begin read2");
    let read2_ticket = read2.ticket().clone();
    let write2 = ws
        .begin_set_ai_global_enabled(true, Some(2))
        .expect("begin write2");
    let write2_ticket = write2.ticket().clone();

    assert!(!ws.finish_refresh_ai_global_policy(
        &read2_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 2,
            updated_at: 200,
        })))
    ));
    assert!(!ws.config_state().is_loading_ai_policy);
    assert!(
        ws.config_state().is_updating_ai_policy,
        "read completion must not clear active write flag"
    );
    assert!(ws.finish_set_ai_global_enabled(
        &write2_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 3,
            updated_at: 300,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(3));

    let cfg_read = ws
        .begin_get_remote_config("theme.active")
        .expect("begin config read");
    let cfg_read_ticket = cfg_read.ticket().clone();
    let cfg_write = ws
        .begin_put_remote_config("theme.active", "\"solarized\"", None)
        .expect("begin config write");
    let cfg_write_ticket = cfg_write.ticket().clone();
    assert!(ws.config_state().is_loading_config);
    assert!(ws.config_state().is_saving_config);

    assert!(ws.finish_put_remote_config(
        &cfg_write_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("solarized"),
            revision: 5,
            updated_at: 500,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert!(ws.config_state().is_loading_config);

    assert!(!ws.finish_get_remote_config(
        &cfg_read_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("old"),
            revision: 4,
            updated_at: 400,
        })))
    ));
    assert!(!ws.config_state().is_loading_config);
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme")
            .map(|e| e.value),
        Some(json!("solarized"))
    );
}

#[test]
fn sync_reload_vault_isolation_app_lock_logout_and_endpoint_switch_guards() {
    let (_temp, mut ws) = open_test_workspace();
    ws.setup_vault("vault-pass-123").expect("setup vault");
    let vault_item = ws
        .create_item(LinuxItemCreate {
            title: "Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Vault body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("create vault item");
    let plain_item = ws
        .create_item(LinuxItemCreate {
            title: "Public".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Public body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create plain item");
    ws.select_item(Some(&vault_item.item.id))
        .expect("select vault item");

    let delta_queue = Arc::new(Mutex::new(VecDeque::from(vec![json!({
        "since_seq": 0,
        "latest_seq": 1,
        "has_more": false,
        "entries": [
            {
                "seq": 1,
                "entity_type": "config",
                "entity_id": "ai.global_enabled",
                "op": "upsert",
                "created_at": 1_700_000_000_001_i64,
                "payload": null
            }
        ],
        "entities": {
            "items": [],
            "folders": [],
            "tags": [],
            "config": [
                {
                    "key": "ai.global_enabled",
                    "value": false,
                    "revision": 4,
                    "updated_at": 1_700_000_000_001_i64
                }
            ]
        }
    })])));
    let queue_ref = delta_queue.clone();
    let server_a = MockServer::start(move |req| {
        let q = queue_ref.clone();
        async move {
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/v1/sync/delta") => {
                    let body = q
                        .lock()
                        .expect("queue lock")
                        .pop_front()
                        .unwrap_or_else(|| {
                            json!({
                                "since_seq": 1,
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
                        });
                    MockHttpResponse::json(200, body.to_string())
                }
                ("POST", "/v1/sync/push") => {
                    MockHttpResponse::json(200, json!({ "results": [] }).to_string())
                }
                ("GET", "/v1/config/ai.global_enabled") => MockHttpResponse::json(
                    200,
                    json!({
                        "key": "ai.global_enabled",
                        "value": false,
                        "revision": 4,
                        "updated_at": 1_700_000_000_001_i64
                    })
                    .to_string(),
                ),
                _ => MockHttpResponse::json(404, json!({ "error": "not found" }).to_string()),
            }
        }
    });

    ws.configure_sync(&server_a.base_url, Some("tok-a".to_string()))
        .expect("configure sync A");
    ws.sync_now().expect("sync now pulls config delta");

    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(4));
    assert!(
        server_a
            .requests()
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/sync/delta")
    );

    let cold = ws.bootstrap_cold_start(10).expect("cold start");
    assert!(!cold.ai_global_policy.enabled);
    assert_eq!(cold.ai_global_policy.revision, Some(4));

    assert!(ws.ai_state().is_vault_blocked);
    assert!(ws.begin_refresh_ai_status(&vault_item.item.id).is_err());
    assert!(ws.begin_trigger_ai_reindex(&vault_item.item.id).is_err());
    assert!(
        !server_a
            .requests()
            .iter()
            .any(|r| r.path.starts_with("/v1/ai/reindex/")),
        "vault AI requests must never hit network"
    );

    let pre_endpoint_ticket = ws
        .begin_refresh_ai_global_policy()
        .expect("begin ticket on A")
        .ticket()
        .clone();

    let server_b = MockServer::start(|_req| async {
        MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
    });
    ws.configure_sync(&server_b.base_url, Some("tok-b".to_string()))
        .expect("switch to B");
    ws.configure_sync(&server_a.base_url, Some("tok-a".to_string()))
        .expect("switch back to A (ABA test)");

    assert!(!ws.finish_refresh_ai_global_policy(
        &pre_endpoint_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 99,
            updated_at: 999,
        })))
    ));
    assert!(!ws.config_state().is_loading_ai_policy);
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("ABA endpoint switch must reject stale cache write")
            .revision,
        Some(4)
    );

    ws.select_item(Some(&plain_item.item.id))
        .expect("select plain item");
    assert!(!ws.ai_state().is_vault_blocked);

    ws.lock_vault().expect("lock vault");
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(4));

    let pre_lock_ticket = ws
        .begin_get_remote_config("theme.active")
        .expect("begin config before app lock")
        .ticket()
        .clone();
    ws.set_local_pin("1234").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(ws.get_cached_config("ai.global_enabled").is_err());
    assert!(ws.list_cached_configs(None).is_err());
    assert!(ws.get_cached_ai_global_enabled().is_err());
    assert!(ws.begin_get_remote_config("theme.active").is_err());
    assert!(!ws.finish_get_remote_config(
        &pre_lock_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("dark"),
            revision: 7,
            updated_at: 700,
        })))
    ));

    assert!(ws.unlock_app_with_pin("1234").expect("unlock app"));
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(4));
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme after unlock"),
        None
    );

    let pre_logout_ticket = ws
        .begin_refresh_ai_global_policy()
        .expect("begin before logout")
        .ticket()
        .clone();
    ws.logout_sync().expect("logout sync");
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().inspected_config, None);
    assert!(!ws.finish_refresh_ai_global_policy(
        &pre_logout_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 12,
            updated_at: 1200,
        })))
    ));
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("logout rejects stale write")
            .revision,
        Some(4)
    );
}

#[test]
fn ai_policy_409_conflict_pending_outbox_guard_and_watch_sync_reload() {
    let (_temp, mut ws) = open_test_workspace();

    ws.set_local_ai_global_enabled(false, None)
        .expect("queue local ai policy change");
    assert!(!ws.get_cached_ai_global_enabled().unwrap().enabled);

    let server_conflict = MockServer::start(|req| async move {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/config/ai.global_enabled") => MockHttpResponse::json(
                200,
                json!({
                    "key": "ai.global_enabled",
                    "value": true,
                    "revision": 5,
                    "updated_at": 1_700_000_000_500_i64
                })
                .to_string(),
            ),
            ("PUT", "/v1/config/ai.global_enabled") => MockHttpResponse::json(
                409,
                json!({
                    "error": "revision mismatch",
                    "base_revision": 1,
                    "current_revision": 5
                })
                .to_string(),
            ),
            ("GET", "/v1/sync/delta") => MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": 1,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 1,
                            "entity_type": "config",
                            "entity_id": "ai.global_enabled",
                            "op": "upsert",
                            "created_at": 1_700_000_000_600_i64,
                            "payload": null
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": [
                            {
                                "key": "ai.global_enabled",
                                "value": false,
                                "revision": 6,
                                "updated_at": 1_700_000_000_600_i64
                            }
                        ]
                    }
                })
                .to_string(),
            ),
            _ => MockHttpResponse::json(404, json!({ "error": "not found" }).to_string()),
        }
    });

    ws.configure_sync(&server_conflict.base_url, Some("tok".to_string()))
        .expect("configure sync");

    let refresh_while_pending = ws
        .get_ai_global_enabled()
        .expect("refresh while outbox pending");
    assert!(
        !refresh_while_pending.policy.enabled,
        "pending local outbox config must not be overwritten by remote GET"
    );
    assert!(refresh_while_pending.is_cached_fallback);

    let conflict_err = ws
        .set_ai_global_enabled(false, Some(1))
        .expect_err("stale revision must surface 409 conflict");
    assert!(matches!(conflict_err, LinuxCoreError::Conflict(_)));
    let notice = ws
        .config_state()
        .ai_policy_conflict
        .as_ref()
        .expect("ai policy conflict notice set");
    assert_eq!(notice.key, AI_GLOBAL_ENABLED_KEY);
    assert_eq!(notice.base_revision, Some(1));
    assert_eq!(notice.current_revision, Some(5));

    server_conflict.queue_ws_event(json!({
        "seq": 1,
        "entity_type": "config",
        "entity_id": "ai.global_enabled",
        "op": "upsert"
    }));
    let watch_rep = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch sync once");
    assert!(watch_rep.pulls_run >= 1);
    assert_eq!(watch_rep.events_received, 1);
    assert_eq!(watch_rep.stop_reason, "max_events");
    assert!(
        !ws.config_state().ai_global_policy.enabled,
        "watch_sync_once must reload cached policy"
    );
}

#[test]
fn policy_and_generic_config_writes_coordinate_ai_global_enabled_and_reject_stale_revisions() {
    let (_temp, mut ws) = open_test_workspace();
    let server = MockServer::start(|req| async move {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/sync/delta") => MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": 1,
                    "has_more": false,
                    "entries": [
                        {
                            "seq": 1,
                            "entity_type": "config",
                            "entity_id": "ai.global_enabled",
                            "op": "upsert",
                            "created_at": 1_700_000_000_600_i64,
                            "payload": null
                        }
                    ],
                    "entities": {
                        "items": [],
                        "folders": [],
                        "tags": [],
                        "config": [
                            {
                                "key": "ai.global_enabled",
                                "value": true,
                                "revision": 6,
                                "updated_at": 1_700_000_000_600_i64
                            }
                        ]
                    }
                })
                .to_string(),
            ),
            ("POST", "/v1/sync/push") => {
                MockHttpResponse::json(200, json!({ "results": [] }).to_string())
            }
            _ => MockHttpResponse::json(404, json!({ "error": "not found" }).to_string()),
        }
    });
    ws.configure_sync(&server.base_url, Some("tok-coord".to_string()))
        .expect("configure sync");

    let policy_runner_1 = ws
        .begin_set_ai_global_enabled(false, Some(1))
        .expect("begin policy write 1");
    let policy_ticket_1 = policy_runner_1.ticket().clone();

    let cfg_runner_1 = ws
        .begin_put_remote_config(AI_GLOBAL_ENABLED_KEY, "true", Some(2))
        .expect("begin generic config write for ai.global_enabled");
    let cfg_ticket_1 = cfg_runner_1.ticket().clone();

    assert!(ws.finish_put_remote_config(
        &cfg_ticket_1,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 3,
            updated_at: 300,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert_eq!(ws.config_state().saving_config_key, None);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(3));

    assert!(!ws.finish_set_ai_global_enabled(
        &policy_ticket_1,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 2,
            updated_at: 200,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(3));
    let cached_after_first = ws
        .get_cached_config(AI_GLOBAL_ENABLED_KEY)
        .expect("cached config")
        .expect("entry present");
    assert_eq!(cached_after_first.revision, 3);
    assert_eq!(cached_after_first.value, json!(true));

    let cfg_runner_2 = ws
        .begin_put_remote_config(AI_GLOBAL_ENABLED_KEY, "false", Some(3))
        .expect("begin generic config write 2");
    let cfg_ticket_2 = cfg_runner_2.ticket().clone();

    let policy_runner_2 = ws
        .begin_set_ai_global_enabled(true, Some(3))
        .expect("begin policy write 2");
    let policy_ticket_2 = policy_runner_2.ticket().clone();

    assert!(ws.finish_set_ai_global_enabled(
        &policy_ticket_2,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 4,
            updated_at: 400,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(4));

    assert!(!ws.finish_put_remote_config(
        &cfg_ticket_2,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 3,
            updated_at: 350,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert_eq!(ws.config_state().saving_config_key, None);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(4));
    let cached_after_second = ws
        .get_cached_config(AI_GLOBAL_ENABLED_KEY)
        .expect("cached config")
        .expect("entry present");
    assert_eq!(cached_after_second.revision, 4);
    assert_eq!(cached_after_second.value, json!(true));

    let policy_runner_3 = ws
        .begin_set_ai_global_enabled(false, Some(4))
        .expect("begin policy write 3 before sync");
    let policy_ticket_3 = policy_runner_3.ticket().clone();

    ws.sync_now().expect("sync pulls newer revision 6");

    assert!(!ws.finish_set_ai_global_enabled(
        &policy_ticket_3,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 5,
            updated_at: 500,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(6));
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("cached policy stays at rev 6")
            .revision,
        Some(6)
    );

    let policy_runner_4 = ws
        .begin_set_ai_global_enabled(false, Some(6))
        .expect("begin policy write 4");
    let policy_ticket_4 = policy_runner_4.ticket().clone();
    let other_cfg_runner = ws
        .begin_put_remote_config("theme.active", "\"nord\"", None)
        .expect("begin unrelated config write");
    let other_cfg_ticket = other_cfg_runner.ticket().clone();

    assert!(ws.finish_put_remote_config(
        &other_cfg_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("nord"),
            revision: 1,
            updated_at: 650,
        }))
    ));
    assert!(ws.finish_set_ai_global_enabled(
        &policy_ticket_4,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 7,
            updated_at: 700,
        }))
    ));
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(7));
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("unrelated config saved")
            .map(|e| e.value),
        Some(json!("nord"))
    );
}

#[test]
fn config_delete_and_recreate_at_revision_one_and_prior_incarnation_rejection() {
    let (_temp, mut ws) = open_test_workspace();
    let store = Arc::new(Mutex::new(std::collections::BTreeMap::from([
        (
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 4,
                updated_at: 1_700_000_000_400,
            },
        ),
        (
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("dark"),
                revision: 5,
                updated_at: 1_700_000_000_500,
            },
        ),
    ])));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<serde_json::Value>::new()));
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        async move {
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                let body = deltas_inner
                    .lock()
                    .expect("deltas lock")
                    .pop_front()
                    .unwrap_or_else(|| {
                        json!({
                            "since_seq": 1,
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
                    });
                return MockHttpResponse::json(200, body.to_string());
            }
            if req.method == "POST" && req.path == "/v1/sync/push" {
                return MockHttpResponse::json(200, json!({ "results": [] }).to_string());
            }
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                match req.method.as_str() {
                    "GET" => {
                        let guard = store_inner.lock().expect("store lock");
                        if let Some(entry) = guard.get(key) {
                            return MockHttpResponse::json(
                                200,
                                serde_json::to_string(entry).unwrap(),
                            );
                        }
                        return MockHttpResponse::json(
                            404,
                            json!({ "error": "not found" }).to_string(),
                        );
                    }
                    "PUT" => {
                        let payload: serde_json::Value =
                            serde_json::from_str(&req.body).expect("valid json");
                        let value = payload
                            .get("value")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        let base_revision = payload.get("base_revision").and_then(|v| v.as_u64());
                        let mut guard = store_inner.lock().expect("store lock");
                        let existing_rev = guard.get(key).map(|e| e.revision);
                        if let Some(expected) = base_revision {
                            let actual = existing_rev.unwrap_or(0);
                            if actual != expected {
                                return MockHttpResponse::json(
                                    409,
                                    json!({
                                        "error": "config revision conflict",
                                        "base_revision": expected,
                                        "current_revision": actual
                                    })
                                    .to_string(),
                                );
                            }
                        }
                        let next_rev = existing_rev.unwrap_or(0) + 1;
                        let entry = ConfigEntry {
                            key: key.to_string(),
                            value,
                            revision: next_rev,
                            updated_at: 1_700_000_001_000 + next_rev as i64,
                        };
                        guard.insert(key.to_string(), entry.clone());
                        return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                    }
                    _ => {}
                }
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok-del".to_string()))
        .expect("configure sync");

    let initial_policy = ws.get_ai_global_enabled().expect("load initial policy");
    assert!(!initial_policy.policy.enabled);
    assert!(initial_policy.policy.configured);
    assert_eq!(initial_policy.policy.revision, Some(4));

    let initial_theme = ws
        .get_remote_config("theme.active")
        .expect("load initial theme");
    assert_eq!(initial_theme.entry.as_ref().map(|e| e.revision), Some(5));

    let stale_cfg_read_ticket = ws
        .begin_get_remote_config(AI_GLOBAL_ENABLED_KEY)
        .expect("begin cross-channel config read before deletion")
        .ticket()
        .clone();

    {
        let mut guard = store.lock().expect("store lock");
        guard.remove(AI_GLOBAL_ENABLED_KEY);
        guard.remove("theme.active");
    }

    let deleted_policy = ws
        .get_ai_global_enabled()
        .expect("remote GET 404 for ai.global_enabled");
    assert!(deleted_policy.policy.enabled);
    assert!(!deleted_policy.policy.configured);
    assert_eq!(deleted_policy.policy.revision, None);
    assert_eq!(
        ws.get_cached_config(AI_GLOBAL_ENABLED_KEY)
            .expect("cached policy deleted"),
        None
    );

    assert!(!ws.finish_get_remote_config(
        &stale_cfg_read_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 4,
            updated_at: 1_700_000_000_400,
        })))
    ));
    assert!(!ws.config_state().is_loading_config);
    assert_eq!(
        ws.get_cached_config(AI_GLOBAL_ENABLED_KEY)
            .expect("prior incarnation read must not resurrect deleted policy"),
        None
    );

    let unrelated_read_ticket = ws
        .begin_get_remote_config("other.setting")
        .expect("begin unrelated config read")
        .ticket()
        .clone();
    let deleted_policy_again = ws
        .get_ai_global_enabled()
        .expect("remote GET 404 for ai.global_enabled while unrelated key read in flight");
    assert_eq!(deleted_policy_again.policy.revision, None);
    assert!(ws.finish_get_remote_config(
        &unrelated_read_ticket,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "other.setting".to_string(),
            value: json!("keep"),
            revision: 1,
            updated_at: 1_700_000_000_900,
        })))
    ));

    let deleted_theme = ws
        .get_remote_config("theme.active")
        .expect("remote GET 404 for theme.active");
    assert_eq!(deleted_theme.entry, None);
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme deleted"),
        None
    );

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 1,
                updated_at: 1_700_000_002_000,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("nord"),
                revision: 1,
                updated_at: 1_700_000_002_001,
            },
        );
    }

    let recreated_policy = ws
        .get_ai_global_enabled()
        .expect("recreated ai.global_enabled at rev 1 must load");
    assert!(!recreated_policy.policy.enabled);
    assert!(recreated_policy.policy.configured);
    assert_eq!(recreated_policy.policy.revision, Some(1));

    let recreated_theme = ws
        .get_remote_config("theme.active")
        .expect("recreated theme.active at rev 1 must load");
    assert_eq!(
        recreated_theme
            .entry
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((1, json!("nord")))
    );

    let updated_policy = ws
        .set_ai_global_enabled(true, Some(1))
        .expect("update recreated policy from rev 1");
    assert_eq!(updated_policy.policy.revision, Some(2));
    let updated_theme = ws
        .put_remote_config("theme.active", "\"solarized\"", Some(1))
        .expect("update recreated theme from rev 1");
    assert_eq!(updated_theme.entry.revision, 2);

    let stale_policy_write_ticket = ws
        .begin_set_ai_global_enabled(false, Some(2))
        .expect("begin policy write before sync delete")
        .ticket()
        .clone();
    let stale_theme_write_ticket = ws
        .begin_put_remote_config("theme.active", "\"dracula\"", Some(2))
        .expect("begin config write before sync delete")
        .ticket()
        .clone();

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(json!({
            "since_seq": 0,
            "latest_seq": 2,
            "has_more": false,
            "entries": [
                {
                    "seq": 1,
                    "entity_type": "config",
                    "entity_id": AI_GLOBAL_ENABLED_KEY,
                    "op": "delete",
                    "created_at": 1_700_000_003_000_i64,
                    "payload": null
                },
                {
                    "seq": 2,
                    "entity_type": "config",
                    "entity_id": "theme.active",
                    "op": "delete",
                    "created_at": 1_700_000_003_001_i64,
                    "payload": null
                }
            ],
            "entities": {
                "items": [],
                "folders": [],
                "tags": [],
                "config": []
            }
        }));

    {
        let mut guard = store.lock().expect("store lock");
        guard.remove(AI_GLOBAL_ENABLED_KEY);
        guard.remove("theme.active");
    }

    ws.pull_now().expect("pull sync delete");
    assert_eq!(
        ws.get_cached_config(AI_GLOBAL_ENABLED_KEY)
            .expect("cached policy removed by sync"),
        None
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme removed by sync"),
        None
    );

    assert!(!ws.finish_set_ai_global_enabled(
        &stale_policy_write_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 3,
            updated_at: 1_700_000_003_100,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert!(!ws.config_state().ai_global_policy.configured);
    assert_eq!(ws.config_state().ai_global_policy.revision, None);

    assert!(!ws.finish_put_remote_config(
        &stale_theme_write_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("dracula"),
            revision: 3,
            updated_at: 1_700_000_003_101,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert_eq!(
        ws.get_cached_config(AI_GLOBAL_ENABLED_KEY)
            .expect("stale policy write must not resurrect"),
        None
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("stale theme write must not resurrect"),
        None
    );

    let recreated_via_put_policy = ws
        .set_ai_global_enabled(false, None)
        .expect("recreate ai.global_enabled at rev 1 after sync delete");
    assert!(!recreated_via_put_policy.policy.enabled);
    assert_eq!(recreated_via_put_policy.policy.revision, Some(1));

    let recreated_via_put_theme = ws
        .put_remote_config("theme.active", "\"catppuccin\"", None)
        .expect("recreate theme.active at rev 1 after sync delete");
    assert_eq!(recreated_via_put_theme.entry.revision, 1);
    assert_eq!(recreated_via_put_theme.entry.value, json!("catppuccin"));

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(true),
                revision: 7,
                updated_at: 1_700_000_004_000,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("gruvbox"),
                revision: 8,
                updated_at: 1_700_000_004_001,
            },
        );
    }
    let _ = ws.get_ai_global_enabled().expect("bump policy to rev 7");
    let _ = ws
        .get_remote_config("theme.active")
        .expect("bump theme to rev 8");

    let pre_sync_delete_read = ws
        .begin_get_remote_config("theme.active")
        .expect("begin read before sync delete")
        .ticket()
        .clone();

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(json!({
            "since_seq": 2,
            "latest_seq": 4,
            "has_more": false,
            "entries": [
                {
                    "seq": 3,
                    "entity_type": "config",
                    "entity_id": AI_GLOBAL_ENABLED_KEY,
                    "op": "delete",
                    "created_at": 1_700_000_004_500_i64,
                    "payload": null
                },
                {
                    "seq": 4,
                    "entity_type": "config",
                    "entity_id": "theme.active",
                    "op": "delete",
                    "created_at": 1_700_000_004_501_i64,
                    "payload": null
                }
            ],
            "entities": {
                "items": [],
                "folders": [],
                "tags": [],
                "config": []
            }
        }));
    {
        let mut guard = store.lock().expect("store lock");
        guard.remove(AI_GLOBAL_ENABLED_KEY);
        guard.remove("theme.active");
    }

    ws.sync_now().expect("sync pulls authoritative delete");
    assert_eq!(ws.config_state().ai_global_policy.revision, None);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme deleted by sync_now"),
        None
    );
    assert!(!ws.finish_get_remote_config(
        &pre_sync_delete_read,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("gruvbox"),
            revision: 8,
            updated_at: 1_700_000_004_001,
        })))
    ));

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(json!({
            "since_seq": 4,
            "latest_seq": 6,
            "has_more": false,
            "entries": [
                {
                    "seq": 5,
                    "entity_type": "config",
                    "entity_id": AI_GLOBAL_ENABLED_KEY,
                    "op": "upsert",
                    "created_at": 1_700_000_005_000_i64,
                    "payload": null
                },
                {
                    "seq": 6,
                    "entity_type": "config",
                    "entity_id": "theme.active",
                    "op": "upsert",
                    "created_at": 1_700_000_005_001_i64,
                    "payload": null
                }
            ],
            "entities": {
                "items": [],
                "folders": [],
                "tags": [],
                "config": [
                    {
                        "key": AI_GLOBAL_ENABLED_KEY,
                        "value": false,
                        "revision": 1,
                        "updated_at": 1_700_000_005_000_i64
                    },
                    {
                        "key": "theme.active",
                        "value": "monokai",
                        "revision": 1,
                        "updated_at": 1_700_000_005_001_i64
                    }
                ]
            }
        }));
    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 1,
                updated_at: 1_700_000_005_000,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("monokai"),
                revision: 1,
                updated_at: 1_700_000_005_001,
            },
        );
    }

    ws.sync_now().expect("sync pulls recreation at rev 1");
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(1));
    assert!(!ws.config_state().ai_global_policy.enabled);
    assert_eq!(
        ws.get_remote_config("theme.active")
            .expect("refresh theme after sync delete+recreate")
            .entry
            .map(|e| (e.revision, e.value)),
        Some((1, json!("monokai")))
    );
    let updated_after_recreate_theme = ws
        .put_remote_config("theme.active", "\"tomorrow\"", Some(1))
        .expect("update recreated theme at rev 1");
    assert_eq!(updated_after_recreate_theme.entry.revision, 2);
    let updated_after_recreate_policy = ws
        .set_ai_global_enabled(true, Some(1))
        .expect("update recreated policy at rev 1");
    assert_eq!(updated_after_recreate_policy.policy.revision, Some(2));
}

#[test]
fn out_of_order_lower_revision_sync_snapshot_preserves_incarnation_and_inflight_writes() {
    let (_temp, mut ws) = open_test_workspace();
    let store = Arc::new(Mutex::new(std::collections::BTreeMap::from([
        (
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 5,
                updated_at: 1_700_000_000_500,
            },
        ),
        (
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("high-contrast"),
                revision: 5,
                updated_at: 1_700_000_000_501,
            },
        ),
    ])));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<serde_json::Value>::new()));
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        async move {
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                let body = deltas_inner
                    .lock()
                    .expect("deltas lock")
                    .pop_front()
                    .unwrap_or_else(|| {
                        json!({
                            "since_seq": 2,
                            "latest_seq": 2,
                            "has_more": false,
                            "entries": [],
                            "entities": {
                                "items": [],
                                "folders": [],
                                "tags": [],
                                "config": []
                            }
                        })
                    });
                return MockHttpResponse::json(200, body.to_string());
            }
            if req.method == "POST" && req.path == "/v1/sync/push" {
                return MockHttpResponse::json(200, json!({ "results": [] }).to_string());
            }
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                match req.method.as_str() {
                    "GET" => {
                        let guard = store_inner.lock().expect("store lock");
                        if let Some(entry) = guard.get(key) {
                            return MockHttpResponse::json(
                                200,
                                serde_json::to_string(entry).unwrap(),
                            );
                        }
                        return MockHttpResponse::json(
                            404,
                            json!({ "error": "not found" }).to_string(),
                        );
                    }
                    "PUT" => {
                        let payload: serde_json::Value =
                            serde_json::from_str(&req.body).expect("valid json");
                        let value = payload
                            .get("value")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        let base_revision = payload.get("base_revision").and_then(|v| v.as_u64());
                        let mut guard = store_inner.lock().expect("store lock");
                        let existing_rev = guard.get(key).map(|e| e.revision);
                        if let Some(expected) = base_revision {
                            let actual = existing_rev.unwrap_or(0);
                            if actual != expected {
                                return MockHttpResponse::json(
                                    409,
                                    json!({
                                        "error": "config revision conflict",
                                        "base_revision": expected,
                                        "current_revision": actual
                                    })
                                    .to_string(),
                                );
                            }
                        }
                        let next_rev = existing_rev.unwrap_or(0) + 1;
                        let entry = ConfigEntry {
                            key: key.to_string(),
                            value,
                            revision: next_rev,
                            updated_at: 1_700_000_001_000 + next_rev as i64,
                        };
                        guard.insert(key.to_string(), entry.clone());
                        return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                    }
                    _ => {}
                }
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok-ooo".to_string()))
        .expect("configure sync");

    let policy_rev5 = ws.get_ai_global_enabled().expect("load policy rev 5");
    assert!(!policy_rev5.policy.enabled);
    assert_eq!(policy_rev5.policy.revision, Some(5));

    let theme_rev5 = ws
        .get_remote_config("theme.active")
        .expect("load theme rev 5");
    assert_eq!(
        theme_rev5
            .entry
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((5, json!("high-contrast")))
    );

    let inflight_theme_ticket = ws
        .begin_put_remote_config("theme.active", "\"solarized\"", Some(5))
        .expect("begin in-flight theme PUT rev 6")
        .ticket()
        .clone();
    let inflight_policy_ticket = ws
        .begin_set_ai_global_enabled(true, Some(5))
        .expect("begin in-flight policy PUT rev 6")
        .ticket()
        .clone();

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(json!({
            "since_seq": 0,
            "latest_seq": 1,
            "has_more": false,
            "entries": [
                {
                    "seq": 1,
                    "entity_type": "config",
                    "entity_id": AI_GLOBAL_ENABLED_KEY,
                    "op": "upsert",
                    "created_at": 1_700_000_000_400_i64,
                    "payload": null
                },
                {
                    "seq": 2,
                    "entity_type": "config",
                    "entity_id": "theme.active",
                    "op": "upsert",
                    "created_at": 1_700_000_000_401_i64,
                    "payload": null
                }
            ],
            "entities": {
                "items": [],
                "folders": [],
                "tags": [],
                "config": [
                    {
                        "key": AI_GLOBAL_ENABLED_KEY,
                        "value": true,
                        "revision": 4,
                        "updated_at": 1_700_000_000_400_i64
                    },
                    {
                        "key": "theme.active",
                        "value": "dark",
                        "revision": 4,
                        "updated_at": 1_700_000_000_401_i64
                    }
                ]
            }
        }));

    ws.pull_now().expect("delayed rev 4 delta pull");

    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme stays at rev 5")
            .map(|e| (e.revision, e.value)),
        Some((5, json!("high-contrast")))
    );
    let cached_policy_after_delay = ws
        .get_cached_ai_global_enabled()
        .expect("cached policy stays at rev 5");
    assert!(!cached_policy_after_delay.enabled);
    assert_eq!(cached_policy_after_delay.revision, Some(5));
    assert_eq!(
        ws.config_state()
            .inspected_config
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((5, json!("high-contrast")))
    );

    assert!(ws.finish_put_remote_config(
        &inflight_theme_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("solarized"),
            revision: 6,
            updated_at: 1_700_000_000_601,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert_eq!(
        ws.config_state()
            .inspected_config
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((6, json!("solarized")))
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme updated to rev 6")
            .map(|e| (e.revision, e.value)),
        Some((6, json!("solarized")))
    );

    assert!(ws.finish_set_ai_global_enabled(
        &inflight_policy_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(true),
            revision: 6,
            updated_at: 1_700_000_000_600,
        }))
    ));
    assert!(!ws.config_state().is_updating_ai_policy);
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(6));
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("cached policy updated to rev 6")
            .revision,
        Some(6)
    );

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(true),
                revision: 7,
                updated_at: 1_700_000_000_700,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("nord"),
                revision: 7,
                updated_at: 1_700_000_000_701,
            },
        );
    }
    let _ = ws.get_ai_global_enabled().expect("load policy rev 7");
    let _ = ws
        .get_remote_config("theme.active")
        .expect("load theme rev 7");

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(json!({
            "since_seq": 1,
            "latest_seq": 2,
            "has_more": false,
            "entries": [
                {
                    "seq": 2,
                    "entity_type": "config",
                    "entity_id": AI_GLOBAL_ENABLED_KEY,
                    "op": "upsert",
                    "created_at": 1_700_000_000_400_i64,
                    "payload": null
                },
                {
                    "seq": 3,
                    "entity_type": "config",
                    "entity_id": "theme.active",
                    "op": "upsert",
                    "created_at": 1_700_000_000_401_i64,
                    "payload": null
                }
            ],
            "entities": {
                "items": [],
                "folders": [],
                "tags": [],
                "config": [
                    {
                        "key": AI_GLOBAL_ENABLED_KEY,
                        "value": false,
                        "revision": 4,
                        "updated_at": 1_700_000_000_400_i64
                    },
                    {
                        "key": "theme.active",
                        "value": "dark",
                        "revision": 4,
                        "updated_at": 1_700_000_000_401_i64
                    }
                ]
            }
        }));

    ws.sync_now()
        .expect("delayed rev 4 sync_now without inflight write");
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(7));
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(
        ws.config_state()
            .inspected_config
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((7, json!("nord")))
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme preserved at rev 7")
            .map(|e| (e.revision, e.value)),
        Some((7, json!("nord")))
    );
    assert_eq!(
        ws.get_cached_ai_global_enabled()
            .expect("cached policy preserved at rev 7")
            .revision,
        Some(7)
    );

    let saved_theme_rev8 = ws
        .put_remote_config("theme.active", "\"zenburn\"", Some(7))
        .expect("PUT rev 8 using rev 7 succeeds");
    assert_eq!(saved_theme_rev8.entry.revision, 8);
    let saved_policy_rev8 = ws
        .set_ai_global_enabled(false, None)
        .expect("PUT policy rev 8 using preserved rev 7 succeeds");
    assert_eq!(saved_policy_rev8.policy.revision, Some(8));
    assert!(!saved_policy_rev8.policy.enabled);

    let stale_write_ticket = ws
        .begin_put_remote_config("theme.active", "\"dracula\"", Some(8))
        .expect("begin stale write check")
        .ticket()
        .clone();
    assert!(!ws.finish_put_remote_config(
        &stale_write_ticket,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("stale"),
            revision: 4,
            updated_at: 400,
        }))
    ));
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme remains at rev 8")
            .map(|e| (e.revision, e.value)),
        Some((8, json!("zenburn")))
    );
}

#[test]
fn same_batch_sync_delete_and_recreate_resets_incarnation_and_keeps_rev_one() {
    let (_temp, mut ws) = open_test_workspace();
    let store = Arc::new(Mutex::new(std::collections::BTreeMap::from([
        (
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 4,
                updated_at: 1_700_000_000_400,
            },
        ),
        (
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("dark"),
                revision: 5,
                updated_at: 1_700_000_000_500,
            },
        ),
    ])));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<MockHttpResponse>::new()));
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        async move {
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
            if let Some(key) = req.path.strip_prefix("/v1/config/") {
                match req.method.as_str() {
                    "GET" => {
                        let guard = store_inner.lock().expect("store lock");
                        if let Some(entry) = guard.get(key) {
                            return MockHttpResponse::json(
                                200,
                                serde_json::to_string(entry).unwrap(),
                            );
                        }
                        return MockHttpResponse::json(
                            404,
                            json!({ "error": "not found" }).to_string(),
                        );
                    }
                    "PUT" => {
                        let payload: serde_json::Value =
                            serde_json::from_str(&req.body).expect("valid json");
                        let value = payload
                            .get("value")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        let base_revision = payload.get("base_revision").and_then(|v| v.as_u64());
                        let mut guard = store_inner.lock().expect("store lock");
                        let existing_rev = guard.get(key).map(|e| e.revision);
                        if let Some(expected) = base_revision {
                            let actual = existing_rev.unwrap_or(0);
                            if actual != expected {
                                return MockHttpResponse::json(
                                    409,
                                    json!({
                                        "error": "config revision conflict",
                                        "base_revision": expected,
                                        "current_revision": actual
                                    })
                                    .to_string(),
                                );
                            }
                        }
                        let next_rev = existing_rev.unwrap_or(0) + 1;
                        let entry = ConfigEntry {
                            key: key.to_string(),
                            value,
                            revision: next_rev,
                            updated_at: 1_700_000_010_000 + next_rev as i64,
                        };
                        guard.insert(key.to_string(), entry.clone());
                        return MockHttpResponse::json(200, serde_json::to_string(&entry).unwrap());
                    }
                    _ => {}
                }
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok-same-batch".to_string()))
        .expect("configure sync");

    let initial_policy = ws.get_ai_global_enabled().expect("load policy rev 4");
    assert!(!initial_policy.policy.enabled);
    assert_eq!(initial_policy.policy.revision, Some(4));

    let initial_theme = ws
        .get_remote_config("theme.active")
        .expect("load theme rev 5");
    assert_eq!(
        initial_theme
            .entry
            .as_ref()
            .map(|e| (e.revision, e.value.clone())),
        Some((5, json!("dark")))
    );

    let pre_theme_read = ws
        .begin_get_remote_config("theme.active")
        .expect("begin pre-delete theme read")
        .ticket()
        .clone();
    let pre_policy_read = ws
        .begin_refresh_ai_global_policy()
        .expect("begin pre-delete policy read")
        .ticket()
        .clone();

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(true),
                revision: 1,
                updated_at: 1_700_000_001_000,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("monokai"),
                revision: 1,
                updated_at: 1_700_000_001_001,
            },
        );
    }

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 0,
                "latest_seq": 4,
                "has_more": false,
                "entries": [
                    {
                        "seq": 1,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "delete",
                        "created_at": 1_700_000_000_900_i64,
                        "payload": null
                    },
                    {
                        "seq": 2,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "delete",
                        "created_at": 1_700_000_000_901_i64,
                        "payload": null
                    },
                    {
                        "seq": 3,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "upsert",
                        "created_at": 1_700_000_001_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 4,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "upsert",
                        "created_at": 1_700_000_001_001_i64,
                        "payload": null
                    }
                ],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [
                        {
                            "key": AI_GLOBAL_ENABLED_KEY,
                            "value": true,
                            "revision": 1,
                            "updated_at": 1_700_000_001_000_i64
                        },
                        {
                            "key": "theme.active",
                            "value": "monokai",
                            "revision": 1,
                            "updated_at": 1_700_000_001_001_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));

    ws.pull_now()
        .expect("same-batch delete+recreate pull_now succeeds");

    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(1));
    assert_eq!(
        ws.get_cached_ai_global_enabled().expect("cached ai policy"),
        ws.config_state().ai_global_policy
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme keeps rev 1")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("monokai")))
    );
    assert_eq!(ws.config_state().inspected_config, None);

    assert!(!ws.finish_get_remote_config(
        &pre_theme_read,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("dark"),
            revision: 5,
            updated_at: 1_700_000_000_500,
        })))
    ));
    assert!(!ws.finish_refresh_ai_global_policy(
        &pre_policy_read,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 4,
            updated_at: 1_700_000_000_400,
        })))
    ));
    assert!(!ws.config_state().is_loading_config);
    assert!(!ws.config_state().is_loading_ai_policy);

    let updated_theme = ws
        .put_remote_config("theme.active", "\"nord\"", Some(1))
        .expect("PUT rev 2 after same-batch delete+recreate");
    assert_eq!(updated_theme.entry.revision, 2);
    assert_eq!(updated_theme.entry.value, json!("nord"));

    let updated_policy = ws
        .set_ai_global_enabled(false, Some(1))
        .expect("PUT policy rev 2 after same-batch delete+recreate");
    assert_eq!(updated_policy.policy.revision, Some(2));
    assert!(!updated_policy.policy.enabled);

    let pre_theme_write = ws
        .begin_put_remote_config("theme.active", "\"stale-write\"", Some(2))
        .expect("begin pre-delete write")
        .ticket()
        .clone();
    let pre_policy_write = ws
        .begin_set_ai_global_enabled(true, Some(2))
        .expect("begin pre-delete policy write")
        .ticket()
        .clone();

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(true),
                revision: 1,
                updated_at: 1_700_000_020_000,
            },
        );
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("catppuccin"),
                revision: 1,
                updated_at: 1_700_000_020_001,
            },
        );
    }

    {
        let mut q = pending_deltas.lock().expect("deltas lock");
        q.push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 4,
                "latest_seq": 6,
                "has_more": true,
                "entries": [
                    {
                        "seq": 5,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "delete",
                        "created_at": 1_700_000_019_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 6,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "delete",
                        "created_at": 1_700_000_019_001_i64,
                        "payload": null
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
        ));
        q.push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 6,
                "latest_seq": 8,
                "has_more": false,
                "entries": [
                    {
                        "seq": 7,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "upsert",
                        "created_at": 1_700_000_020_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 8,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "upsert",
                        "created_at": 1_700_000_020_001_i64,
                        "payload": null
                    }
                ],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [
                        {
                            "key": AI_GLOBAL_ENABLED_KEY,
                            "value": true,
                            "revision": 1,
                            "updated_at": 1_700_000_020_000_i64
                        },
                        {
                            "key": "theme.active",
                            "value": "catppuccin",
                            "revision": 1,
                            "updated_at": 1_700_000_020_001_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));
    }

    ws.sync_now()
        .expect("multi-page delete+recreate sync_now succeeds");

    assert!(!ws.finish_put_remote_config(
        &pre_theme_write,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("stale-write"),
            revision: 3,
            updated_at: 1_700_000_020_500,
        }))
    ));
    assert!(!ws.finish_set_ai_global_enabled(
        &pre_policy_write,
        Ok(ConfigSaveExecution::SavedRemote(ConfigEntry {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            value: json!(false),
            revision: 3,
            updated_at: 1_700_000_020_501,
        }))
    ));
    assert!(!ws.config_state().is_saving_config);
    assert!(!ws.config_state().is_updating_ai_policy);

    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("cached theme after multi-page delete+recreate")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("catppuccin")))
    );
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(1));

    let theme_rev3 = ws
        .put_remote_config("theme.active", "\"solarized\"", Some(1))
        .expect("update theme to rev 2")
        .entry;
    assert_eq!(theme_rev3.revision, 2);
    let theme_rev4 = ws
        .put_remote_config("theme.active", "\"dracula\"", Some(2))
        .expect("update theme to rev 3")
        .entry;
    assert_eq!(theme_rev4.revision, 3);

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 8,
                "latest_seq": 8,
                "has_more": false,
                "entries": [
                    {
                        "seq": 8,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "upsert",
                        "created_at": 1_700_000_020_001_i64,
                        "payload": null
                    }
                ],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [
                        {
                            "key": "theme.active",
                            "value": "catppuccin",
                            "revision": 1,
                            "updated_at": 1_700_000_020_001_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));

    ws.pull_now()
        .expect("out-of-order rev 1 snapshot after prior delete+recreate");
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("higher rev 3 preserved when no new delete occurred")
            .map(|e| (e.revision, e.value)),
        Some((3, json!("dracula")))
    );

    {
        let mut q = pending_deltas.lock().expect("deltas lock");
        q.push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 8,
                "latest_seq": 10,
                "has_more": true,
                "entries": [
                    {
                        "seq": 9,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "delete",
                        "created_at": 1_700_000_030_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 10,
                        "entity_type": "config",
                        "entity_id": "theme.active",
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
                            "key": "theme.active",
                            "value": "tokyo-night",
                            "revision": 1,
                            "updated_at": 1_700_000_030_001_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));
        q.push_back(MockHttpResponse::json(
            503,
            json!({ "error": "temporarily unavailable" }).to_string(),
        ));
    }

    assert!(
        ws.pull_now().is_err(),
        "second page 503 should fail pull_now"
    );
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("rev 1 from page 1 preserved immediately after partial pull failure")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("tokyo-night")))
    );
    ws.sync_now()
        .expect("subsequent sync_now after partial multi-page failure");
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("rev 1 from page 1 must survive partial multi-page failure")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("tokyo-night")))
    );

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 10,
                "latest_seq": 12,
                "has_more": false,
                "entries": [
                    {
                        "seq": 11,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "delete",
                        "created_at": 1_700_000_040_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 12,
                        "entity_type": "config",
                        "entity_id": "theme.active",
                        "op": "upsert",
                        "created_at": 1_700_000_040_001_i64,
                        "payload": null
                    }
                ],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [
                        {
                            "key": "theme.active",
                            "value": "everforest",
                            "revision": 1,
                            "updated_at": 1_700_000_040_001_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("tokyo-night"),
                revision: 1,
                updated_at: 1_700_000_030_001,
            },
        );
    }
    let _ = ws
        .put_remote_config("theme.active", "\"kanagawa\"", Some(1))
        .expect("bump theme to rev 2 before watch delete+recreate");

    {
        let mut guard = store.lock().expect("store lock");
        guard.insert(
            "theme.active".to_string(),
            ConfigEntry {
                key: "theme.active".to_string(),
                value: json!("everforest"),
                revision: 1,
                updated_at: 1_700_000_040_001,
            },
        );
    }

    let pre_watch_read = ws
        .begin_get_remote_config("theme.active")
        .expect("begin pre-watch read")
        .ticket()
        .clone();

    server.queue_ws_event(json!({
        "seq": 12,
        "entity_type": "config",
        "entity_id": "theme.active",
        "op": "upsert"
    }));
    let watch_rep = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch sync once delete+recreate");
    assert_eq!(watch_rep.events_received, 1);
    assert_eq!(
        ws.get_cached_config("theme.active")
            .expect("watch_sync_once keeps recreated rev 1")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("everforest")))
    );
    assert!(!ws.finish_get_remote_config(
        &pre_watch_read,
        Ok(ConfigFetchExecution::Remote(Some(ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("kanagawa"),
            revision: 2,
            updated_at: 1_700_000_035_000,
        })))
    ));
    let post_watch_update = ws
        .put_remote_config("theme.active", "\"gruvbox\"", Some(1))
        .expect("PUT rev 2 after watch delete+recreate");
    assert_eq!(post_watch_update.entry.revision, 2);
    assert_eq!(post_watch_update.entry.value, json!("gruvbox"));
}

#[test]
fn watch_runner_overlap_with_set_active_theme_preserves_recreated_config() {
    let (_temp, mut ws) = open_test_workspace();
    let store = Arc::new(Mutex::new(std::collections::BTreeMap::from([
        (
            AI_GLOBAL_ENABLED_KEY.to_string(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_string(),
                value: json!(false),
                revision: 5,
                updated_at: 1_700_000_000_500,
            },
        ),
        (
            "keymap.mode".to_string(),
            ConfigEntry {
                key: "keymap.mode".to_string(),
                value: json!("vim"),
                revision: 5,
                updated_at: 1_700_000_000_500,
            },
        ),
    ])));
    let pending_deltas = Arc::new(Mutex::new(VecDeque::<MockHttpResponse>::new()));
    let delta_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let delta_started_ref = delta_started.clone();
    let store_ref = store.clone();
    let deltas_ref = pending_deltas.clone();

    let server = MockServer::start(move |req| {
        let store_inner = store_ref.clone();
        let deltas_inner = deltas_ref.clone();
        let delta_started_inner = delta_started_ref.clone();
        async move {
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                delta_started_inner.store(true, std::sync::atomic::Ordering::Release);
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
            if let Some(key) = req.path.strip_prefix("/v1/config/")
                && req.method == "GET"
            {
                let guard = store_inner.lock().expect("store lock");
                if let Some(entry) = guard.get(key) {
                    return MockHttpResponse::json(200, serde_json::to_string(entry).unwrap());
                }
                return MockHttpResponse::json(404, json!({ "error": "not found" }).to_string());
            }
            MockHttpResponse::json(404, json!({ "error": "not found" }).to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok-watch-overlap".to_string()))
        .expect("configure sync");

    let initial_policy = ws.get_ai_global_enabled().expect("load policy rev 5");
    assert!(!initial_policy.policy.enabled);
    assert_eq!(initial_policy.policy.revision, Some(5));

    let initial_keymap = ws
        .get_remote_config("keymap.mode")
        .expect("load keymap mode rev 5");
    assert_eq!(
        initial_keymap.entry.map(|e| (e.revision, e.value)),
        Some((5, json!("vim")))
    );

    pending_deltas
        .lock()
        .expect("deltas lock")
        .push_back(MockHttpResponse::json(
            200,
            json!({
                "since_seq": 0,
                "latest_seq": 4,
                "has_more": false,
                "entries": [
                    {
                        "seq": 1,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "delete",
                        "created_at": 1_700_000_001_000_i64,
                        "payload": null
                    },
                    {
                        "seq": 2,
                        "entity_type": "config",
                        "entity_id": "keymap.mode",
                        "op": "delete",
                        "created_at": 1_700_000_001_001_i64,
                        "payload": null
                    },
                    {
                        "seq": 3,
                        "entity_type": "config",
                        "entity_id": AI_GLOBAL_ENABLED_KEY,
                        "op": "upsert",
                        "created_at": 1_700_000_001_100_i64,
                        "payload": null
                    },
                    {
                        "seq": 4,
                        "entity_type": "config",
                        "entity_id": "keymap.mode",
                        "op": "upsert",
                        "created_at": 1_700_000_001_101_i64,
                        "payload": null
                    }
                ],
                "entities": {
                    "items": [],
                    "folders": [],
                    "tags": [],
                    "config": [
                        {
                            "key": AI_GLOBAL_ENABLED_KEY,
                            "value": true,
                            "revision": 1,
                            "updated_at": 1_700_000_001_100_i64
                        },
                        {
                            "key": "keymap.mode",
                            "value": "emacs",
                            "revision": 1,
                            "updated_at": 1_700_000_001_101_i64
                        }
                    ]
                }
            })
            .to_string(),
        ));

    server.queue_ws_event(json!({
        "seq": 4,
        "entity_type": "config",
        "entity_id": "keymap.mode",
        "op": "upsert"
    }));

    let watch_runner = ws.begin_watch_sync().expect("begin watch runner");
    let handle = ws.tokio_handle();
    let watch_thread =
        std::thread::spawn(move || handle.block_on(watch_runner.run(Some(1), Some(5), true)));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !delta_started.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "watch runner did not pull delta"
        );
        std::thread::yield_now();
    }

    for _ in 0..25 {
        ws.set_active_theme("dark")
            .expect("overlapping set_active_theme reload");
    }

    let watch_outcome = watch_thread.join().expect("join watch thread");
    ws.finish_watch_sync(watch_outcome)
        .expect("finish watch sync");

    ws.set_active_theme("dark")
        .expect("post-watch reload via set_active_theme");

    assert_eq!(
        ws.get_cached_config("keymap.mode")
            .expect("cached keymap mode after overlapping reload")
            .map(|e| (e.revision, e.value)),
        Some((1, json!("emacs")))
    );
    assert!(ws.config_state().ai_global_policy.enabled);
    assert_eq!(ws.config_state().ai_global_policy.revision, Some(1));
    assert_eq!(
        ws.get_cached_ai_global_enabled().expect("cached ai policy"),
        ws.config_state().ai_global_policy
    );
}

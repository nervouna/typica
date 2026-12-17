use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use typica_crypto::encrypt_inline_item;
use typica_linux_core::{
    CreatePublicShareRequest, InMemoryKeyring, LinuxCoreError, LinuxItemCreate, LinuxItemPatch,
    LinuxWorkspaceState, SecretKeyring,
};
use typica_model::{
    AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, ItemCreate, ItemKind,
};
use typica_storage::Storage;

fn make_workspace() -> (TempDir, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let ws = LinuxWorkspaceState::open(db_path, blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("open workspace");
    (dir, ws)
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
struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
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
struct MockMultipart {
    sha256: String,
    mime_type: String,
    expected_byte_size: u64,
    parts: HashMap<u32, (String, Vec<u8>)>,
}

struct MockSyncState {
    expected_token: String,
    seq: u64,
    sync_log: Vec<Value>,
    items: HashMap<String, Value>,
    folders: HashMap<String, Value>,
    tags: HashMap<String, Value>,
    blobs: HashMap<String, (Vec<u8>, String)>,
    staged_r2: HashMap<String, (Vec<u8>, String)>,
    thumbs: HashMap<String, (Vec<u8>, String, String)>,
    multipart_uploads: HashMap<String, MockMultipart>,
    multipart_seq: usize,
    requests: Vec<(String, String)>,
    ws_connections: usize,
    drop_next_ws: bool,
    in_flight_sync: usize,
    max_concurrent_sync: usize,
    delta_calls_started: usize,
    delta_delay_queue: VecDeque<Duration>,
    shares_created: Vec<Value>,
}

impl MockSyncState {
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
            in_flight_sync: 0,
            max_concurrent_sync: 0,
            delta_calls_started: 0,
            delta_delay_queue: VecDeque::new(),
            shares_created: Vec::new(),
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

#[derive(Clone)]
struct WsMessage(String);

struct MockSyncServer {
    base_url: String,
    state: Arc<Mutex<MockSyncState>>,
    ws_tx: broadcast::Sender<WsMessage>,
    runtime: tokio::runtime::Runtime,
    task: tokio::task::JoinHandle<()>,
}

impl MockSyncServer {
    fn start(expected_token: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        let state = Arc::new(Mutex::new(MockSyncState::new(expected_token)));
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
                    handle_conn(stream, state, ws_tx).await;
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

async fn read_head(stream: &mut TcpStream) -> Option<(Vec<u8>, usize)> {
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

fn parse_head(head_bytes: &[u8]) -> Option<(String, String, String, HashMap<String, String>)> {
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

async fn handle_conn(
    mut stream: TcpStream,
    state: Arc<Mutex<MockSyncState>>,
    ws_tx: broadcast::Sender<WsMessage>,
) {
    let Some((raw, head_end)) = read_head(&mut stream).await else {
        return;
    };
    let Some((method, path, query, headers)) = parse_head(&raw[..head_end]) else {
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
                            let frame = mock_ws_encode_frame(0x1, msg.0.as_bytes());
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

    let (is_sync_op, delay_opt) = if (method == "GET" && path == "/v1/sync/delta")
        || (method == "POST" && path == "/v1/sync/push")
    {
        let mut g = state.lock().unwrap();
        g.in_flight_sync += 1;
        g.max_concurrent_sync = g.max_concurrent_sync.max(g.in_flight_sync);
        let delay = if method == "GET" && path == "/v1/sync/delta" {
            g.delta_calls_started += 1;
            g.delta_delay_queue.pop_front()
        } else {
            None
        };
        (true, delay)
    } else {
        (false, None)
    };

    let resp = dispatch(&state, &method, &path, &query, &headers, &body);
    if let Some(delay) = delay_opt {
        tokio::time::sleep(delay).await;
    }
    if is_sync_op {
        let mut g = state.lock().unwrap();
        g.in_flight_sync = g.in_flight_sync.saturating_sub(1);
    }
    let reason = match resp.status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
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

fn dispatch(
    state: &Arc<Mutex<MockSyncState>>,
    method: &str,
    path: &str,
    query: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> MockResponse {
    let mut g = state.lock().unwrap();
    g.requests.push((method.to_owned(), path.to_owned()));
    let expected_auth = format!("Bearer {}", g.expected_token);
    if headers.get("authorization") != Some(&expected_auth) {
        return MockResponse::json(401, &json!({ "error": "Unauthorized" }));
    }

    match (method, path) {
        ("GET", "/v1/sync/delta") => {
            let since_seq = query
                .split('&')
                .find_map(|p| p.strip_prefix("since_seq="))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let mut entries = Vec::new();
            let mut items = Vec::new();
            let mut folders = Vec::new();
            let mut tags = Vec::new();
            let mut seen_items = HashSet::new();
            let mut seen_folders = HashSet::new();
            let mut seen_tags = HashSet::new();
            for entry in &g.sync_log {
                let seq = entry["seq"].as_u64().unwrap_or(0);
                if seq <= since_seq {
                    continue;
                }
                entries.push(entry.clone());
                let etype = entry["entity_type"].as_str().unwrap_or("");
                let eid = entry["entity_id"].as_str().unwrap_or("").to_owned();
                if etype == "item"
                    && seen_items.insert(eid.clone())
                    && let Some(item) = g.items.get(&eid)
                {
                    items.push(item.clone());
                } else if etype == "folder"
                    && seen_folders.insert(eid.clone())
                    && let Some(folder) = g.folders.get(&eid)
                {
                    folders.push(folder.clone());
                } else if etype == "tag"
                    && seen_tags.insert(eid.clone())
                    && let Some(tag) = g.tags.get(&eid)
                {
                    tags.push(tag.clone());
                }
            }
            MockResponse::json(
                200,
                &json!({
                    "since_seq": since_seq,
                    "latest_seq": g.seq,
                    "has_more": false,
                    "entries": entries,
                    "entities": {
                        "items": items,
                        "folders": folders,
                        "tags": tags,
                        "config": []
                    }
                }),
            )
        }
        ("POST", "/v1/sync/push") => {
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            let muts = parsed["mutations"].as_array().cloned().unwrap_or_default();
            let mut results = Vec::new();
            for m in muts {
                let cid = m["client_mutation_id"].as_str().unwrap_or("").to_owned();
                let etype = m["entity_type"].as_str().unwrap_or("item").to_owned();
                let eid = m["entity_id"].as_str().unwrap_or("").to_owned();
                let op = m["op"].as_str().unwrap_or("upsert").to_owned();
                let data = &m["data"];
                if etype == "item" && op == "upsert" {
                    if let Some(sha) = data["blob_sha256"].as_str()
                        && !g.blobs.contains_key(sha)
                    {
                        return MockResponse::json(
                            404,
                            &json!({ "error": "Referenced blob not found" }),
                        );
                    }
                    let seq = g.next_seq();
                    let kind = data["kind"].as_str().unwrap_or("markdown");
                    let title = data["title"].as_str().unwrap_or("");
                    let mime_type = data["mime_type"]
                        .as_str()
                        .unwrap_or("application/octet-stream");
                    let byte_size = data["blob_sha256"]
                        .as_str()
                        .and_then(|s| g.blobs.get(s))
                        .map_or(0, |(b, _)| b.len() as u64);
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
                        "ai_index_status": "pending",
                        "byte_size": byte_size,
                        "metadata": {},
                        "pinned": false,
                        "revision": 1,
                        "created_at": 1_000,
                        "updated_at": 1_000,
                        "deleted_at": null,
                        "tags": [],
                        "backlinks": [],
                        "outgoing_links": []
                    });
                    g.items.insert(eid.clone(), item.clone());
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
                        "revision": 1,
                        "item": item
                    }));
                } else {
                    let seq = g.next_seq();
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
            MockResponse::json(
                200,
                &json!({
                    "results": results,
                    "conflicts": [],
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
                return MockResponse::json(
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
                return MockResponse::json(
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
            MockResponse::json(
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
                MockMultipart {
                    sha256: sha.clone(),
                    mime_type: mime,
                    expected_byte_size: byte_size,
                    parts: HashMap::new(),
                },
            );
            MockResponse::json(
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
            MockResponse::json(200, &json!({ "part_number": part_number, "etag": etag }))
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
            MockResponse::json(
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
            MockResponse::json(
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
            MockResponse::json(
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
            MockResponse::json(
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
                return MockResponse::json(404, &json!({ "error": "Thumbnail not found" }));
            };
            let mut resp = MockResponse::bytes(200, mime, bytes.clone());
            resp.headers.push(("ETag".to_owned(), etag.clone()));
            resp
        }
        ("GET", p) if p.starts_with("/v1/blobs/") => {
            let sha = p.trim_start_matches("/v1/blobs/");
            let Some((bytes, mime)) = g.blobs.get(sha) else {
                return MockResponse::json(404, &json!({ "error": "Blob not found" }));
            };
            MockResponse::bytes(200, mime, bytes.clone())
        }
        ("POST", "/v1/shares") => {
            let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
            let item_id = parsed["item_id"].as_str().unwrap_or("").to_owned();
            if !g.items.contains_key(&item_id) {
                return MockResponse::json(404, &json!({ "error": "Item not found" }));
            }
            let slug = parsed
                .get("slug")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("share-{}", g.shares_created.len() + 1));
            let record = json!({
                "slug": slug,
                "item_id": item_id,
                "has_password": parsed.get("password").and_then(Value::as_str).is_some(),
                "expires_at": Value::Null,
                "allow_download": parsed.get("allow_download").and_then(Value::as_bool).unwrap_or(true),
                "created_at": 1_735_603_200_000i64,
                "revoked_at": Value::Null,
                "share_url": format!("/s/{slug}")
            });
            g.shares_created.push(record.clone());
            MockResponse::json(201, &record)
        }
        _ => MockResponse::json(404, &json!({ "error": "Not found" })),
    }
}

#[test]
fn linux_sync_now_auto_uploads_small_and_multipart_local_blobs() {
    let (_dir, mut ws) = make_workspace();

    let small_bytes = b"linux-auto-upload-small-blob".to_vec();
    let small_sha = ws
        .register_local_blob("image/png", &small_bytes, false)
        .expect("register small");
    ws.create_item_with_blob(
        LinuxItemCreate {
            title: "Small Image".to_string(),
            kind: ItemKind::Image,
            content_inline: None,
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        },
        Some(small_sha.clone()),
        Some("image/png".to_string()),
    )
    .expect("create small item");

    let big_bytes = vec![0x3Cu8; 20 * 1024 * 1024 + 17];
    let big_sha = ws
        .register_local_blob("video/mp4", &big_bytes, false)
        .expect("register big");
    ws.create_item_with_blob(
        LinuxItemCreate {
            title: "Large Video".to_string(),
            kind: ItemKind::Video,
            content_inline: None,
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        },
        Some(big_sha.clone()),
        Some("video/mp4".to_string()),
    )
    .expect("create big item");

    let server = MockSyncServer::start("pat_linux_blob");
    ws.configure_pat(&server.base_url, "pat_linux_blob")
        .expect("configure pat");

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
fn linux_upload_fetch_blob_and_thumbnail_routes_update_cache_and_meta() {
    let (_dir1, ws1) = make_workspace();
    let server = MockSyncServer::start("pat_linux_thumb");
    ws1.configure_sync(&server.base_url, Some("pat_linux_thumb".to_string()))
        .expect("configure ws1");

    let media_bytes = b"linux-uploaded-image-payload-123".to_vec();
    let sha = ws1
        .register_local_blob("image/jpeg", &media_bytes, false)
        .expect("register local blob");

    let thumb_v1 = b"thumb-webp-v1".to_vec();
    ws1.upload_blob_thumbnail(&sha, &thumb_v1, "image/webp")
        .expect("upload thumbnail 201");

    let expected_thumb_key = format!("thumbs/{}/{}/{sha}.webp", &sha[0..2], &sha[2..4]);
    let meta1 = ws1
        .get_blob_meta(&sha)
        .expect("get meta")
        .expect("meta exists");
    assert_eq!(
        meta1.thumb_r2_key.as_deref(),
        Some(expected_thumb_key.as_str())
    );

    ws1.upload_blob(&sha).expect("upload_blob");

    let thumb_v2 = b"thumb-png-v2".to_vec();
    ws1.upload_blob_thumbnail(&sha, &thumb_v2, "image/png")
        .expect("upload thumbnail 200 overwrite");

    assert_eq!(
        ws1.fetch_blob_thumbnail(&sha)
            .expect("fetch existing thumbnail"),
        Some(thumb_v2)
    );
    let missing_sha = mock_sha256_hex(b"no-thumbnail-for-this-sha");
    assert_eq!(
        ws1.fetch_blob_thumbnail(&missing_sha)
            .expect("fetch missing thumbnail"),
        None
    );

    assert!(matches!(
        ws1.upload_blob("bad-sha"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        ws1.upload_blob(&mock_sha256_hex(b"not-in-cache")),
        Err(LinuxCoreError::NotFound(_))
    ));
    assert!(matches!(
        ws1.upload_blob_thumbnail(&sha, &[], "image/webp"),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let (_dir2, ws2) = make_workspace();
    ws2.configure_sync(&server.base_url, Some("pat_linux_thumb".to_string()))
        .expect("configure ws2");

    assert!(
        ws2.get_cached_blob(&sha)
            .expect("get cached before fetch")
            .is_none()
    );
    let fetched = ws2.fetch_blob(&sha, true).expect("fetch_blob from server");
    assert_eq!(fetched, media_bytes);
    assert_eq!(
        ws2.get_cached_blob(&sha).expect("get cached after fetch"),
        Some(media_bytes.clone())
    );
    let meta2 = ws2
        .get_blob_meta(&sha)
        .expect("meta2")
        .expect("meta2 exists");
    assert_eq!(meta2.mime_type, "image/jpeg");
    assert_eq!(meta2.byte_size, media_bytes.len() as u64);

    let get_count_before = server
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p)| m == "GET" && p == &format!("/v1/blobs/{sha}"))
        .count();
    let fetched_again = ws2.fetch_blob(&sha, true).expect("fetch_blob cache hit");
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
fn linux_watch_sync_once_handles_ws_events_pushes_reconnects_and_vault_refresh() {
    let (_dir, mut ws) = make_workspace();
    let setup = ws
        .setup_vault_with_recovery("watch-vault-pass")
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("watch-vault-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");

    let local_blob = b"watch-pushed-local-blob".to_vec();
    let local_sha = ws
        .register_local_blob("application/octet-stream", &local_blob, false)
        .expect("register blob");
    let created_local = ws
        .create_item_with_blob(
            LinuxItemCreate {
                title: "Local Watch Blob".to_string(),
                kind: ItemKind::File,
                content_inline: None,
                folder_id: None,
                pinned: false,
                tag_names: vec![],
                encrypt: false,
            },
            Some(local_sha.clone()),
            Some("application/octet-stream".to_string()),
        )
        .expect("create local blob item");
    let local_item_id = created_local.item.id;

    let server = MockSyncServer::start("pat_linux_watch");
    ws.configure_pat(&server.base_url, "pat_linux_watch")
        .expect("configure pat");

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
    let expected_local_id = local_item_id.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if state_ref.lock().unwrap().ws_connections >= 1
                && state_ref
                    .lock()
                    .unwrap()
                    .items
                    .contains_key(&expected_local_id)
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
        let _ = ws_tx_1.send(WsMessage(msg));
    });

    let report1 = ws
        .watch_sync_once(Some(1), Some(5), false)
        .expect("watch_sync_once 1");
    assert_eq!(report1.events_received, 1);
    assert!(report1.pulls_run >= 1);
    assert!(report1.pushes_run >= 1);
    assert!(report1.last_synced_seq >= 2);
    assert_eq!(report1.stop_reason, "max_events");
    assert_eq!(ws.outbox_pending(), 0);
    assert_eq!(
        server.state.lock().unwrap().blobs.get(&local_sha),
        Some(&(local_blob, "application/octet-stream".to_owned()))
    );
    assert!(ws.items().iter().any(|i| i.id == "watch-remote-e2ee-1"));

    let hits1 = ws
        .search("WatchVaultToken111", None, None, 10, 0)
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
        let _ = ws_tx_2.send(WsMessage(msg));
    });

    let report2 = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch_sync_once reconnect");
    assert_eq!(report2.events_received, 1);
    assert!(report2.reconnects >= 1);
    assert_eq!(report2.stop_reason, "max_events");

    let hits2 = ws
        .search("WatchReconnectToken222", None, None, 10, 0)
        .expect("search vault after reconnect");
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0].item_id, "watch-remote-e2ee-2");

    let tag_hits = ws
        .search("WatchRenamedTag777", None, None, 10, 0)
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
fn linux_e2ee_v1_vault_isolation_for_blobs_watch_and_shares() {
    let (_dir, mut ws) = make_workspace();
    let setup = ws
        .setup_vault_with_recovery("vault-isolation-pass")
        .expect("setup vault");
    let vmk = typica_crypto::derive_vault_master_key("vault-isolation-pass", &setup.vault_kdf_salt)
        .expect("derive vmk");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");

    let blob_bytes = b"plain-image-bytes".to_vec();
    let sha = ws
        .register_local_blob("image/png", &blob_bytes, false)
        .expect("register blob");

    let encrypt_flag_err = ws.create_item_with_blob(
        LinuxItemCreate {
            title: "Encrypt Blob Reject".to_string(),
            kind: ItemKind::Image,
            content_inline: None,
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        },
        Some(sha.clone()),
        Some("image/png".to_string()),
    );
    assert!(matches!(
        encrypt_flag_err,
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let vault_folder_err = ws.create_item_with_blob(
        LinuxItemCreate {
            title: "Vault Folder Blob Reject".to_string(),
            kind: ItemKind::File,
            content_inline: None,
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        },
        Some(sha.clone()),
        Some("application/pdf".to_string()),
    );
    assert!(matches!(
        vault_folder_err,
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let public_blob_item = ws
        .create_item_with_blob(
            LinuxItemCreate {
                title: "Public Blob".to_string(),
                kind: ItemKind::Image,
                content_inline: None,
                folder_id: None,
                pinned: false,
                tag_names: vec![],
                encrypt: false,
            },
            Some(sha),
            Some("image/png".to_string()),
        )
        .expect("create public blob item");

    let move_into_vault_err = ws.patch_item(
        &public_blob_item.item.id,
        LinuxItemPatch {
            base_revision: public_blob_item.item.revision,
            folder_id: Some(vault_folder.id),
            ..Default::default()
        },
        "owner",
    );
    assert!(matches!(
        move_into_vault_err,
        Err(LinuxCoreError::InvalidInput(_))
    ));

    ws.lock_vault().expect("lock vault");
    assert!(!ws.is_vault_unlocked());

    let server = MockSyncServer::start("pat_linux_isolation");
    ws.configure_pat(&server.base_url, "pat_linux_isolation")
        .expect("configure pat");

    let enc_locked = encrypt_inline_item(
        &vmk,
        "vk_1",
        "locked-watch-e2ee",
        "Locked Vault Title",
        Some("LockedSecretToken555"),
    )
    .expect("encrypt item");
    {
        let mut g = server.state.lock().unwrap();
        let seq = g.next_seq();
        g.items.insert(
            "locked-watch-e2ee".to_owned(),
            json!({
                "id": "locked-watch-e2ee",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "title": ENCRYPTED_TITLE_PLACEHOLDER,
                "content_inline": enc_locked.content_inline,
                "folder_id": null,
                "encryption_mode": "e2ee_v1",
                "encryption_meta": enc_locked.encryption_meta,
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
            "seq": seq,
            "entity_type": "item",
            "entity_id": "locked-watch-e2ee",
            "op": "upsert",
            "payload": null,
            "created_at": 2_000
        }));
    }

    let state_ref = Arc::clone(&server.state);
    let ws_tx = server.ws_tx.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while state_ref.lock().unwrap().ws_connections < 1 {
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let seq = state_ref.lock().unwrap().seq;
        let msg = json!({
            "seq": seq,
            "entity_type": "item",
            "entity_id": "locked-watch-e2ee",
            "op": "upsert"
        })
        .to_string();
        let _ = ws_tx.send(WsMessage(msg));
    });

    let rep = ws
        .watch_sync_once(Some(1), Some(5), true)
        .expect("watch while locked");
    assert_eq!(rep.events_received, 1);

    let locked_view = ws
        .items()
        .iter()
        .find(|i| i.id == "locked-watch-e2ee")
        .expect("locked item in workspace list");
    assert_eq!(locked_view.encryption_mode, EncryptionMode::E2eeV1);
    assert!(locked_view.decryption_locked);
    assert_eq!(locked_view.title, ENCRYPTED_TITLE_PLACEHOLDER);

    let locked_search = ws
        .search("LockedSecretToken555", None, None, 10, 0)
        .expect("search locked");
    assert!(locked_search.is_empty());

    ws.select_item(Some("locked-watch-e2ee"))
        .expect("select locked item");
    ws.open_share_sheet()
        .expect("open share sheet surfaces vault block");
    assert!(ws.share_state().is_vault_blocked);
    assert!(matches!(
        ws.begin_load_shares("locked-watch-e2ee"),
        Err(LinuxCoreError::VaultItemNotShareable)
    ));
    assert!(matches!(
        ws.create_share_for_item(
            "locked-watch-e2ee",
            CreatePublicShareRequest::new("locked-watch-e2ee"),
        ),
        Err(LinuxCoreError::VaultItemNotShareable)
    ));

    assert!(ws.unlock_vault("vault-isolation-pass").expect("unlock"));
    let unlocked_search = ws
        .search("LockedSecretToken555", None, None, 10, 0)
        .expect("search unlocked");
    assert_eq!(unlocked_search.len(), 1);
    assert_eq!(unlocked_search[0].item_id, "locked-watch-e2ee");

    assert!(matches!(
        ws.create_share_for_item(
            "locked-watch-e2ee",
            CreatePublicShareRequest::new("locked-watch-e2ee"),
        ),
        Err(LinuxCoreError::VaultItemNotShareable)
    ));

    server.shutdown();
}

#[test]
fn linux_watch_serializes_with_sync_pull_push_and_share_create() {
    let (_dir, mut ws) = make_workspace();
    let server = MockSyncServer::start("pat_linux_serial");
    ws.configure_pat(&server.base_url, "pat_linux_serial")
        .expect("configure pat");

    {
        let mut g = server.state.lock().unwrap();
        let seq1 = g.next_seq();
        g.folders.insert(
            "folder-serial-1".to_owned(),
            json!({
                "id": "folder-serial-1",
                "parent_id": null,
                "name": "Folder V1",
                "icon": null,
                "sort_order": 0,
                "is_vault": false,
                "ai_index_policy": "inherit",
                "created_at": 1_000,
                "updated_at": 1_000,
                "deleted_at": null
            }),
        );
        g.sync_log.push(json!({
            "seq": seq1,
            "entity_type": "folder",
            "entity_id": "folder-serial-1",
            "op": "upsert",
            "payload": null,
            "created_at": 1_000
        }));
        g.delta_delay_queue.push_back(Duration::from_millis(250));
    }

    let watch_runner = ws.begin_watch_sync().expect("begin watch 1");
    let handle1 = ws.tokio_handle();
    let watch_thread =
        std::thread::spawn(move || handle1.block_on(watch_runner.run(Some(5), Some(1), true)));

    let deadline = Instant::now() + Duration::from_secs(3);
    while server.state.lock().unwrap().delta_calls_started < 1 {
        assert!(Instant::now() < deadline, "watch never started delta pull");
        std::thread::sleep(Duration::from_millis(10));
    }

    {
        let mut g = server.state.lock().unwrap();
        let seq2 = g.next_seq();
        g.folders.insert(
            "folder-serial-1".to_owned(),
            json!({
                "id": "folder-serial-1",
                "parent_id": null,
                "name": "Folder V2",
                "icon": null,
                "sort_order": 0,
                "is_vault": false,
                "ai_index_policy": "inherit",
                "created_at": 1_000,
                "updated_at": 2_000,
                "deleted_at": null
            }),
        );
        g.sync_log.push(json!({
            "seq": seq2,
            "entity_type": "folder",
            "entity_id": "folder-serial-1",
            "op": "upsert",
            "payload": null,
            "created_at": 2_000
        }));
    }

    let sync_runner = ws.begin_sync_now().expect("begin async sync");
    let sync_outcome = ws.tokio_handle().block_on(sync_runner.run());
    let sync_rep = ws.finish_sync_now(sync_outcome).expect("finish async sync");
    assert_eq!(sync_rep.last_synced_seq, 2);

    let watch_outcome = watch_thread.join().expect("join watch thread 1");
    let watch_rep = ws.finish_watch_sync(watch_outcome).expect("finish watch 1");
    assert_eq!(watch_rep.stop_reason, "timeout");
    assert_eq!(ws.last_synced_seq(), 2);
    assert_eq!(
        ws.folders()
            .iter()
            .find(|f| f.id == "folder-serial-1")
            .map(|f| f.name.as_str()),
        Some("Folder V2")
    );
    assert_eq!(server.state.lock().unwrap().max_concurrent_sync, 1);

    {
        let mut g = server.state.lock().unwrap();
        let seq3 = g.next_seq();
        g.folders.insert(
            "folder-serial-1".to_owned(),
            json!({
                "id": "folder-serial-1",
                "parent_id": null,
                "name": "Folder V3",
                "icon": null,
                "sort_order": 0,
                "is_vault": false,
                "ai_index_policy": "inherit",
                "created_at": 1_000,
                "updated_at": 3_000,
                "deleted_at": null
            }),
        );
        g.sync_log.push(json!({
            "seq": seq3,
            "entity_type": "folder",
            "entity_id": "folder-serial-1",
            "op": "upsert",
            "payload": null,
            "created_at": 3_000
        }));
        g.delta_delay_queue.push_back(Duration::from_millis(250));
    }

    let watch_runner2 = ws.begin_watch_sync().expect("begin watch 2");
    let handle2 = ws.tokio_handle();
    let watch_thread2 =
        std::thread::spawn(move || handle2.block_on(watch_runner2.run(Some(5), Some(1), true)));

    let deadline2 = Instant::now() + Duration::from_secs(3);
    while server.state.lock().unwrap().delta_calls_started < 3 {
        assert!(Instant::now() < deadline2, "watch 2 never started delta");
        std::thread::sleep(Duration::from_millis(10));
    }

    {
        let mut g = server.state.lock().unwrap();
        let seq4 = g.next_seq();
        g.folders.insert(
            "folder-serial-1".to_owned(),
            json!({
                "id": "folder-serial-1",
                "parent_id": null,
                "name": "Folder V4",
                "icon": null,
                "sort_order": 0,
                "is_vault": false,
                "ai_index_policy": "inherit",
                "created_at": 1_000,
                "updated_at": 4_000,
                "deleted_at": null
            }),
        );
        g.sync_log.push(json!({
            "seq": seq4,
            "entity_type": "folder",
            "entity_id": "folder-serial-1",
            "op": "upsert",
            "payload": null,
            "created_at": 4_000
        }));
    }

    let pull_rep = ws.pull_now().expect("pull_now after watch 2");
    assert_eq!(pull_rep.last_synced_seq, 4);
    let watch_outcome2 = watch_thread2.join().expect("join watch thread 2");
    ws.finish_watch_sync(watch_outcome2)
        .expect("finish watch 2");
    assert_eq!(
        ws.folders()
            .iter()
            .find(|f| f.id == "folder-serial-1")
            .map(|f| f.name.as_str()),
        Some("Folder V4")
    );
    assert_eq!(server.state.lock().unwrap().max_concurrent_sync, 1);

    let note_a = ws
        .create_item(LinuxItemCreate {
            title: "Watch Push Concurrent".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note A");
    let note_b = ws
        .create_item(LinuxItemCreate {
            title: "Watch Share Concurrent".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note B");

    let watch_runner3 = ws.begin_watch_sync().expect("begin watch 3");
    let handle3 = ws.tokio_handle();
    let watch_thread3 =
        std::thread::spawn(move || handle3.block_on(watch_runner3.run(Some(5), Some(1), false)));

    let deadline3 = Instant::now() + Duration::from_secs(3);
    while server.state.lock().unwrap().ws_connections < 3 {
        assert!(Instant::now() < deadline3, "watch 3 never connected");
        std::thread::sleep(Duration::from_millis(10));
    }

    let _ = ws.push_now().expect("push_now during/after watch 3");
    let share = ws
        .create_share_for_item(
            &note_b.item.id,
            CreatePublicShareRequest::new(note_b.item.id.clone()),
        )
        .expect("create share after watch 3");
    assert_eq!(share.item_id, note_b.item.id);
    let watch_outcome3 = watch_thread3.join().expect("join watch thread 3");
    ws.finish_watch_sync(watch_outcome3)
        .expect("finish watch 3");

    assert_eq!(ws.outbox_pending(), 0);
    assert_eq!(server.state.lock().unwrap().max_concurrent_sync, 1);
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .items
            .contains_key(&note_a.item.id)
    );
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .items
            .contains_key(&note_b.item.id)
    );

    server.shutdown();
}

#[test]
fn linux_oversized_blob_fetch_returns_bytes_while_skipping_disk_cache() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let ws = LinuxWorkspaceState::open(db_path, blobs_dir, 32, keyring).expect("open workspace");

    let server = MockSyncServer::start("pat_linux_oversize");
    ws.configure_sync(&server.base_url, Some("pat_linux_oversize".to_string()))
        .expect("configure sync");

    let payload = vec![0x42u8; 128];
    let sha = mock_sha256_hex(&payload);
    {
        let mut g = server.state.lock().unwrap();
        g.blobs
            .insert(sha.clone(), (payload.clone(), "image/png".to_owned()));
    }

    assert!(!ws.is_blob_cached(&sha).expect("uncached before fetch"));
    let fetched = ws.fetch_blob(&sha, true).expect("fetch oversized blob");
    assert_eq!(fetched, payload);
    assert!(
        !ws.is_blob_cached(&sha)
            .expect("still uncached after oversized fetch")
    );
    assert!(ws.get_cached_blob(&sha).expect("get cached").is_none());

    let meta = ws
        .get_blob_meta(&sha)
        .expect("meta lookup")
        .expect("meta stored");
    assert_eq!(meta.byte_size, 128);
    assert_eq!(meta.mime_type, "image/png");

    server.shutdown();
}

#[test]
fn linux_upload_blob_thumbnail_rejects_encrypted_blob_meta_and_e2ee_items() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let mut ws = LinuxWorkspaceState::open(&db_path, blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("open workspace");
    let setup = ws
        .setup_vault_with_recovery("linux-thumb-vault-pass")
        .expect("setup vault");
    let vmk =
        typica_crypto::derive_vault_master_key("linux-thumb-vault-pass", &setup.vault_kdf_salt)
            .expect("derive vmk");

    let server = MockSyncServer::start("pat_linux_thumb_e2ee");
    ws.configure_sync(&server.base_url, Some("pat_linux_thumb_e2ee".to_string()))
        .expect("configure sync");

    let enc_meta_sha = ws
        .register_local_blob("image/png", b"linux-enc-meta-blob", false)
        .expect("register enc meta blob");
    let e2ee_item_sha = ws
        .register_local_blob("image/png", b"linux-e2ee-item-blob", false)
        .expect("register e2ee item blob");
    let deleted_e2ee_sha = ws
        .register_local_blob("video/mp4", b"linux-deleted-e2ee-blob", false)
        .expect("register deleted e2ee blob");
    let plain_sha = ws
        .register_local_blob("image/png", b"linux-plain-blob", false)
        .expect("register plain blob");

    let storage = Storage::open(&db_path).expect("open storage");
    let mut enc_meta = storage
        .get_blob_meta(&enc_meta_sha)
        .expect("get meta")
        .expect("meta exists");
    enc_meta.is_encrypted = true;
    storage.upsert_blob_meta(&enc_meta).expect("mark encrypted");

    let enc1 = encrypt_inline_item(&vmk, "vk_1", "linux-e2ee-blob-item", "Secret Image", None)
        .expect("encrypt item 1");
    storage
        .create_item(
            ItemCreate {
                id: Some("linux-e2ee-blob-item".to_string()),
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
        "linux-deleted-e2ee-blob-item",
        "Deleted Secret Video",
        None,
    )
    .expect("encrypt item 2");
    storage
        .create_item(
            ItemCreate {
                id: Some("linux-deleted-e2ee-blob-item".to_string()),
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
        .delete_item("linux-deleted-e2ee-blob-item", false, "owner", 1_100)
        .expect("soft delete e2ee item");
    drop(storage);

    ws.create_item_with_blob(
        LinuxItemCreate {
            title: "Plain Image".to_string(),
            kind: ItemKind::Image,
            content_inline: None,
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        },
        Some(plain_sha.clone()),
        Some("image/png".to_string()),
    )
    .expect("create plain item");

    let thumb_payload = b"linux-plaintext-thumb".to_vec();
    assert!(matches!(
        ws.upload_blob_thumbnail(&enc_meta_sha, &thumb_payload, "image/webp"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        ws.upload_blob_thumbnail(&e2ee_item_sha, &thumb_payload, "image/webp"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        ws.upload_blob_thumbnail(&deleted_e2ee_sha, &thumb_payload, "image/webp"),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let blob_service = ws.prepare_blob_service().expect("prepare blob service");
    assert!(matches!(
        ws.tokio_handle()
            .block_on(blob_service.upload_blob_thumbnail(
                &e2ee_item_sha,
                &thumb_payload,
                "image/webp",
            )),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    ws.lock_vault().expect("lock vault");
    assert!(matches!(
        ws.upload_blob_thumbnail(&e2ee_item_sha, &thumb_payload, "image/webp"),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    ws.upload_blob_thumbnail(&plain_sha, &thumb_payload, "image/webp")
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

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use typica_crypto::{
    KdfParams, decrypt_inline_item, encrypt_inline_item, setup_vault_credentials, unwrap_dek,
};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ConfigEntry, ENCRYPTED_TITLE_PLACEHOLDER,
    EncryptionMode, Folder, Item, ItemCreate, ItemDetail, ItemKind, ItemLink, ItemLinkNeighbor,
    LinkType, LinkedItemSummary, MAX_INLINE_CONTENT_BYTES, ModelError, PushMutation,
    SyncDeltaEntities, SyncDeltaResponse, SyncEntityType, SyncLogEntry, SyncOp, SyncPushResponse,
    Tag, TagSummary,
};
use typica_storage::{BlobCache, LocalSearchQuery, OutboxStatus, Storage};
use typica_sync::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiIndexStatusResponse, AiReindexResponse, ByteRange,
    ContentRange, DeltaPullConfig, GraphSnapshot, OutboxPushConfig, PushOutcomeKind,
    RemoteSearchMode, RemoteSearchRequest, RemoteSearchResponse, SYNC_STATE_VAULT_CHECK,
    SYNC_STATE_VAULT_SALT, SYNC_STATE_VAULT_WRAPPED_RECOVERY, SyncClientConfig, SyncEngine,
    SyncEngineConfig, SyncError, SyncHttpClient, SyncNotification, SyncWsEvent, SyncWsMessage,
    UploadThumbnailResponse, WatchOptions, WatchStopReason, WsListenerConfig, apply_delta_page,
    apply_delta_page_with_vmk, collect_rekeyed_remote_revisions, pull_delta_all,
    pull_delta_all_with_vmk, pull_delta_once, push_outbox_all, push_outbox_once,
    rotate_vault_with_remote_sync, sha256_hex, verify_remote_vault_params_match_local,
};

struct PrefixedStream {
    prefix: Vec<u8>,
    offset: usize,
    inner: TcpStream,
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.offset < self.prefix.len() {
            let remaining = &self.prefix[self.offset..];
            let to_copy = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..to_copy]);
            self.offset += to_copy;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Clone)]
struct MockHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockHttpResponse {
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

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct MockMultipartUpload {
    sha256: String,
    mime_type: String,
    expected_byte_size: u64,
    parts: HashMap<u32, (String, Vec<u8>)>,
}

struct MockState {
    expected_token: String,
    seq: u64,
    sync_log: Vec<SyncLogEntry>,
    items: HashMap<String, ItemDetail>,
    folders: HashMap<String, Folder>,
    tags: HashMap<String, Tag>,
    configs: HashMap<String, ConfigEntry>,
    blobs: HashMap<String, (Vec<u8>, String)>,
    thumbs: HashMap<String, (Vec<u8>, String, String)>,
    staged_r2: HashMap<String, (Vec<u8>, String)>,
    multipart_uploads: HashMap<String, MockMultipartUpload>,
    aborted_multipart_uploads: Vec<String>,
    multipart_threshold_bytes: Option<u64>,
    multipart_part_size_bytes: Option<u64>,
    omit_presign_upload_method: bool,
    forced_multipart_upload_id: Option<String>,
    multipart_upload_seq: usize,
    queued_part_failures: VecDeque<(u32, MockHttpResponse)>,
    queued_complete_failures: VecDeque<MockHttpResponse>,
    applied_mutations: HashMap<String, Value>,
    queued_push_failures: VecDeque<MockHttpResponse>,
    queued_delta_responses: VecDeque<SyncDeltaResponse>,
    external_upload_url: Option<String>,
    requests: Vec<RecordedRequest>,
    ws_connections: usize,
    ws_attempts: usize,
    drop_next_ws: bool,
    force_http_409: bool,
    reject_ws_status: Option<u16>,
    graph_override: Option<Value>,
    search_override: Option<Value>,
    search_results_override: Option<Vec<Value>>,
    ai_status_overrides: HashMap<String, MockHttpResponse>,
    ai_reindex_overrides: HashMap<String, MockHttpResponse>,
    folder_scoped_token: Option<String>,
    config_conflict_etag_only: bool,
    vault_params: Option<Value>,
    revisions: HashMap<String, Vec<Value>>,
    last_vault_setup_body: Option<Value>,
    drop_next_push_response: bool,
    omit_push_item_payloads: bool,
    blob_presign_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

impl MockState {
    fn new(expected_token: &str) -> Self {
        Self {
            expected_token: expected_token.to_owned(),
            seq: 0,
            sync_log: Vec::new(),
            items: HashMap::new(),
            folders: HashMap::new(),
            tags: HashMap::new(),
            configs: HashMap::new(),
            blobs: HashMap::new(),
            thumbs: HashMap::new(),
            staged_r2: HashMap::new(),
            multipart_uploads: HashMap::new(),
            aborted_multipart_uploads: Vec::new(),
            multipart_threshold_bytes: None,
            multipart_part_size_bytes: None,
            omit_presign_upload_method: false,
            forced_multipart_upload_id: None,
            multipart_upload_seq: 0,
            queued_part_failures: VecDeque::new(),
            queued_complete_failures: VecDeque::new(),
            applied_mutations: HashMap::new(),
            queued_push_failures: VecDeque::new(),
            queued_delta_responses: VecDeque::new(),
            external_upload_url: None,
            requests: Vec::new(),
            ws_connections: 0,
            ws_attempts: 0,
            drop_next_ws: false,
            force_http_409: false,
            reject_ws_status: None,
            graph_override: None,
            search_override: None,
            search_results_override: None,
            ai_status_overrides: HashMap::new(),
            ai_reindex_overrides: HashMap::new(),
            folder_scoped_token: None,
            config_conflict_etag_only: false,
            vault_params: None,
            revisions: HashMap::new(),
            last_vault_setup_body: None,
            drop_next_push_response: false,
            omit_push_item_payloads: false,
            blob_presign_gate: None,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

struct MockServer {
    base_url: String,
    state: Arc<Mutex<MockState>>,
    ws_tx: broadcast::Sender<WsControl>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
enum WsControl {
    Text(String),
    DropAll,
}

impl MockServer {
    async fn start(expected_token: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(MockState::new(expected_token)));
        let (ws_tx, _) = broadcast::channel(64);
        let state_clone = Arc::clone(&state);
        let ws_tx_clone = ws_tx.clone();

        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&state_clone);
                let ws_tx = ws_tx_clone.clone();
                tokio::spawn(async move {
                    handle_connection(stream, state, ws_tx).await;
                });
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            state,
            ws_tx,
            task,
        }
    }

    fn broadcast_event(&self, event: &SyncWsEvent) {
        let _ = self
            .ws_tx
            .send(WsControl::Text(serde_json::to_string(event).unwrap()));
    }

    fn drop_ws_connections(&self) {
        let _ = self.ws_tx.send(WsControl::DropAll);
    }

    fn shutdown(self) {
        self.task.abort();
    }
}

async fn read_http_head(stream: &mut TcpStream) -> Option<(Vec<u8>, usize)> {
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

fn parse_headers(head_bytes: &[u8]) -> Option<(String, String, String, HashMap<String, String>)> {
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

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<MockState>>,
    ws_tx: broadcast::Sender<WsControl>,
) {
    let Some((raw, head_end)) = read_http_head(&mut stream).await else {
        return;
    };
    let Some((method, path, query, headers)) = parse_headers(&raw[..head_end]) else {
        return;
    };

    let is_ws = method == "GET"
        && path == "/v1/sync/ws"
        && headers
            .get("upgrade")
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_ws {
        let reject_status = {
            let mut guard = state.lock().unwrap();
            guard.ws_attempts += 1;
            guard.reject_ws_status
        };
        if let Some(status) = reject_status {
            let reason = match status {
                503 => "Service Unavailable",
                403 => "Forbidden",
                _ => "Error",
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            return;
        }
        let expected_auth = {
            let guard = state.lock().unwrap();
            format!("Bearer {}", guard.expected_token)
        };
        let auth_ok = headers
            .get("authorization")
            .is_some_and(|v| v == &expected_auth);
        if !auth_ok {
            let resp =
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            return;
        }

        let prefixed = PrefixedStream {
            prefix: raw,
            offset: 0,
            inner: stream,
        };
        let ws_stream = match accept_hdr_async(prefixed, |_req: &Request, resp: Response| {
            Ok::<Response, ErrorResponse>(resp)
        })
        .await
        {
            Ok(ws) => ws,
            Err(_) => return,
        };

        let should_drop_immediately = {
            let mut guard = state.lock().unwrap();
            guard.ws_connections += 1;
            let drop_flag = guard.drop_next_ws;
            guard.drop_next_ws = false;
            drop_flag
        };
        if should_drop_immediately {
            return;
        }

        let mut ws_rx = ws_tx.subscribe();
        let (mut write, mut read) = ws_stream.split();

        loop {
            tokio::select! {
                incoming = read.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            if text.as_str() == "ping" || text.contains("\"ping\"") {
                                let last_seq = state.lock().unwrap().seq;
                                let pong = json!({ "type": "pong", "last_seq": last_seq }).to_string();
                                if write.send(Message::Text(pong.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        _ => {}
                    }
                }
                ctrl = ws_rx.recv() => {
                    match ctrl {
                        Ok(WsControl::Text(txt)) => {
                            if write.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                        Ok(WsControl::DropAll) => {
                            let _ = write.close().await;
                            break;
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
    while body.len() < content_length {
        let mut extra = vec![0u8; content_length - body.len()];
        let Ok(n) = stream.read(&mut extra).await else {
            return;
        };
        if n == 0 {
            return;
        }
        body.extend_from_slice(&extra[..n]);
    }
    body.truncate(content_length);

    let req = RecordedRequest {
        method,
        path,
        query,
        headers,
        body,
    };

    let gate = if req.method == "POST" && req.path == "/v1/blobs/presign" {
        state.lock().unwrap().blob_presign_gate.take()
    } else {
        None
    };
    if let Some((entered, release)) = gate {
        entered.notify_one();
        release.notified().await;
    }

    let response = dispatch_http_request(&state, req);
    let reason = match response.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        416 => "Range Not Satisfiable",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Status",
    };

    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for (k, v) in response.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&response.body).await;
    let _ = stream.flush().await;
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            out.insert(k.to_owned(), v.to_owned());
        }
    }
    out
}

fn dispatch_http_request(state: &Arc<Mutex<MockState>>, req: RecordedRequest) -> MockHttpResponse {
    let mut guard = state.lock().unwrap();
    guard.requests.push(req.clone());

    let expected_auth = format!("Bearer {}", guard.expected_token);
    let scoped_auth = guard
        .folder_scoped_token
        .as_ref()
        .map(|tok| format!("Bearer {tok}"));
    let auth_header = req.headers.get("authorization");
    let is_folder_scoped = scoped_auth.as_ref().is_some_and(|s| auth_header == Some(s));
    if auth_header != Some(&expected_auth) && !is_folder_scoped {
        return MockHttpResponse::json(401, &json!({ "error": "Unauthorized" }));
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/sync/delta") => handle_delta(&mut guard, &req.query),
        ("POST", "/v1/sync/push") => handle_push(&mut guard, &req.body),
        ("POST", "/v1/blobs/presign") => handle_blob_presign(&mut guard, &req.body),
        ("POST", "/v1/blobs/multipart/create") => handle_multipart_create(&mut guard, &req.body),
        ("PUT", path) if path.starts_with("/v1/blobs/multipart/") && path.contains("/part/") => {
            handle_multipart_part(&mut guard, path, &req.query, &req.body)
        }
        ("POST", path)
            if path.starts_with("/v1/blobs/multipart/") && path.ends_with("/complete") =>
        {
            handle_multipart_complete(&mut guard, path, &req.body)
        }
        ("DELETE", path) if path.starts_with("/v1/blobs/multipart/") => {
            handle_multipart_abort(&mut guard, path, &req.query)
        }
        ("POST", "/v1/blobs/commit") => handle_blob_commit(&mut guard, &req.body),
        ("PUT", path) if path.starts_with("/v1/blobs/thumb/") => {
            let sha = path.trim_start_matches("/v1/blobs/thumb/");
            handle_thumb_put(&mut guard, sha, &req.headers, &req.body)
        }
        ("PUT", path) if path.starts_with("/v1/blobs/upload/") => {
            let sha = path.trim_start_matches("/v1/blobs/upload/");
            handle_blob_upload(&mut guard, sha, &req.headers, &req.body)
        }
        ("GET", path) if path.starts_with("/v1/blobs/") && path.ends_with("/thumb") => {
            let sha = path
                .trim_start_matches("/v1/blobs/")
                .trim_end_matches("/thumb");
            handle_thumb_get(&guard, sha)
        }
        ("GET", path) if path.starts_with("/v1/blobs/") => {
            let sha = path.trim_start_matches("/v1/blobs/");
            handle_blob_get(&guard, sha, req.headers.get("range").map(String::as_str))
        }
        ("GET", "/v1/graph") => handle_graph(&guard, &req.query),
        ("POST", "/v1/search") => handle_remote_search(&guard, &req.body),
        ("GET", path) if path.starts_with("/v1/ai/reindex/") => {
            let item_id = path.trim_start_matches("/v1/ai/reindex/");
            handle_ai_status(&guard, item_id)
        }
        ("POST", path) if path.starts_with("/v1/ai/reindex/") => {
            let item_id = path.trim_start_matches("/v1/ai/reindex/");
            handle_ai_reindex(&guard, item_id)
        }
        ("GET", path) if path.starts_with("/v1/config/") => {
            if is_folder_scoped {
                return MockHttpResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Folder-scoped tokens cannot access global config"
                    }),
                );
            }
            let key = path.trim_start_matches("/v1/config/");
            handle_config_get(&guard, key)
        }
        ("PUT", path) if path.starts_with("/v1/config/") => {
            if is_folder_scoped {
                return MockHttpResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Folder-scoped tokens cannot access global config"
                    }),
                );
            }
            let key = path.trim_start_matches("/v1/config/");
            handle_config_put(&mut guard, key, &req.body)
        }
        ("GET", "/v1/auth/vault/params") => {
            if is_folder_scoped {
                return MockHttpResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Owner scope required"
                    }),
                );
            }
            match &guard.vault_params {
                Some(params) => MockHttpResponse::json(200, params),
                None => MockHttpResponse::json(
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
                return MockHttpResponse::json(
                    403,
                    &json!({
                        "error": "Forbidden",
                        "message": "Owner scope required"
                    }),
                );
            }
            let parsed: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            guard.last_vault_setup_body = Some(parsed.clone());
            let overwrite = parsed["overwrite"].as_bool() == Some(true);
            if guard.vault_params.is_some() && !overwrite {
                return MockHttpResponse::json(
                    409,
                    &json!({ "error": "Vault is already configured" }),
                );
            }
            let mut rekeyed_count = 0usize;
            if let Some(rekeyed) = parsed["rekeyed_revisions"].as_array() {
                if !rekeyed.is_empty() && !overwrite {
                    return MockHttpResponse::json(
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
                    if let Some(revs) = guard.revisions.get_mut(item_id) {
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
            guard.vault_params = Some(stored.clone());
            let mut resp = stored;
            resp["rekeyed_revisions"] = json!(rekeyed_count);
            MockHttpResponse::json(200, &resp)
        }
        ("GET", path) if path.starts_with("/v1/items/") && path.ends_with("/revisions") => {
            let item_id = path
                .trim_start_matches("/v1/items/")
                .trim_end_matches("/revisions");
            if guard.revisions.contains_key(item_id) || guard.items.contains_key(item_id) {
                let revs = guard.revisions.get(item_id).cloned().unwrap_or_default();
                MockHttpResponse::json(200, &json!({ "item_id": item_id, "revisions": revs }))
            } else {
                MockHttpResponse::json(404, &json!({ "error": "Item not found" }))
            }
        }
        _ => MockHttpResponse::json(404, &json!({ "error": "Not found" })),
    }
}

fn handle_delta(state: &mut MockState, query: &str) -> MockHttpResponse {
    if let Some(queued) = state.queued_delta_responses.pop_front() {
        return MockHttpResponse::json(200, &serde_json::to_value(queued).unwrap());
    }
    let params = parse_query_params(query);
    let since_seq = params
        .get("since_seq")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200);
    let folder_filter = params.get("folder_id").cloned();

    let mut matching: Vec<SyncLogEntry> = state
        .sync_log
        .iter()
        .filter(|e| e.seq > since_seq)
        .filter(|e| {
            if let Some(ref fid) = folder_filter {
                match e.entity_type {
                    SyncEntityType::Folder => &e.entity_id == fid,
                    SyncEntityType::Item => {
                        state
                            .items
                            .get(&e.entity_id)
                            .and_then(|i| i.item.folder_id.as_ref())
                            == Some(fid)
                    }
                    SyncEntityType::Tag => true,
                    SyncEntityType::Config => false,
                }
            } else {
                true
            }
        })
        .cloned()
        .collect();
    matching.sort_by_key(|e| e.seq);

    let has_more = matching.len() > limit;
    let page_entries: Vec<SyncLogEntry> = matching.into_iter().take(limit).collect();
    let latest_seq = page_entries.last().map_or(state.seq, |e| e.seq);

    let mut items = Vec::new();
    let mut folders = Vec::new();
    let mut tags = Vec::new();
    let mut config = Vec::new();
    let mut seen_items = std::collections::HashSet::new();
    let mut seen_folders = std::collections::HashSet::new();
    let mut seen_tags = std::collections::HashSet::new();
    let mut seen_configs = std::collections::HashSet::new();

    for entry in &page_entries {
        match entry.entity_type {
            SyncEntityType::Item => {
                if seen_items.insert(entry.entity_id.clone())
                    && let Some(item) = state.items.get(&entry.entity_id)
                {
                    items.push(item.clone());
                }
            }
            SyncEntityType::Folder => {
                if seen_folders.insert(entry.entity_id.clone())
                    && let Some(folder) = state.folders.get(&entry.entity_id)
                {
                    folders.push(folder.clone());
                }
            }
            SyncEntityType::Tag => {
                if seen_tags.insert(entry.entity_id.clone())
                    && let Some(tag) = state.tags.get(&entry.entity_id)
                {
                    tags.push(tag.clone());
                }
            }
            SyncEntityType::Config => {
                if seen_configs.insert(entry.entity_id.clone())
                    && let Some(cfg) = state.configs.get(&entry.entity_id)
                {
                    config.push(cfg.clone());
                }
            }
        }
    }

    let resp = SyncDeltaResponse {
        since_seq,
        latest_seq,
        has_more,
        entries: page_entries,
        entities: SyncDeltaEntities {
            items,
            folders,
            tags,
            config,
        },
    };
    MockHttpResponse::json(200, &serde_json::to_value(resp).unwrap())
}

fn handle_push(state: &mut MockState, body: &[u8]) -> MockHttpResponse {
    if let Some(fail) = state.queued_push_failures.pop_front() {
        return fail;
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid JSON" }));
    };
    let mutations: Vec<PushMutation> =
        serde_json::from_value(parsed.get("mutations").cloned().unwrap_or(Value::Null)).unwrap();

    let mut results = Vec::new();
    let mut conflicts = Vec::new();

    for m in mutations {
        if let Some(prev) = state.applied_mutations.get(&m.client_mutation_id) {
            let mut replay = prev.clone();
            replay["replayed"] = json!(true);
            if replay.get("status").and_then(Value::as_str) == Some("conflict") {
                conflicts.push(replay.clone());
            }
            results.push(replay);
            continue;
        }

        let data = m.data.clone().unwrap_or_else(|| json!({}));
        let entity_id = m
            .entity_id
            .clone()
            .unwrap_or_else(|| format!("gen-{}", state.seq + 1));

        match m.entity_type {
            SyncEntityType::Item => {
                if entity_id == "missing-item-id" {
                    return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
                }
                if m.op == SyncOp::Delete {
                    let permanent = m.permanent.unwrap_or(false);
                    let existing = state.items.get(&entity_id).cloned();
                    let Some(mut item_detail) = existing else {
                        return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
                    };
                    if let Some(base_rev) = m.base_revision
                        && base_rev != item_detail.item.revision
                    {
                        let res = json!({
                            "client_mutation_id": m.client_mutation_id,
                            "status": "conflict",
                            "replayed": false,
                            "entity_type": "item",
                            "entity_id": entity_id,
                            "op": "delete",
                            "seq": Value::Null,
                            "base_revision": base_rev,
                            "current_revision": item_detail.item.revision,
                            "current_item": item_detail,
                            "conflict": {
                                "reason": "revision_mismatch",
                                "base_revision": base_rev,
                                "current_revision": item_detail.item.revision,
                                "current_item": item_detail,
                            }
                        });
                        state
                            .applied_mutations
                            .insert(m.client_mutation_id.clone(), res.clone());
                        conflicts.push(res.clone());
                        results.push(res);
                        continue;
                    }
                    let seq = state.next_seq();
                    if permanent {
                        state.items.remove(&entity_id);
                    } else {
                        item_detail.item.revision += 1;
                        item_detail.item.deleted_at = Some(9_999);
                        item_detail.item.updated_at = 9_999;
                        state.items.insert(entity_id.clone(), item_detail.clone());
                    }
                    state.sync_log.push(SyncLogEntry {
                        seq,
                        entity_type: SyncEntityType::Item,
                        entity_id: entity_id.clone(),
                        op: SyncOp::Delete,
                        payload: Some(json!({ "permanent": permanent })),
                        created_at: 9_999,
                    });
                    let mut res = json!({
                        "client_mutation_id": m.client_mutation_id,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "item",
                        "entity_id": entity_id,
                        "op": "delete",
                        "seq": seq,
                        "permanent": permanent,
                        "deleted_at": 9_999
                    });
                    if !state.omit_push_item_payloads {
                        res["revision"] = if permanent {
                            Value::Null
                        } else {
                            json!(item_detail.item.revision)
                        };
                    }
                    state
                        .applied_mutations
                        .insert(m.client_mutation_id.clone(), res.clone());
                    results.push(res);
                } else if let Some(existing) = state.items.get(&entity_id).cloned() {
                    let base_rev = m.base_revision.unwrap_or(0);
                    if base_rev != existing.item.revision {
                        let conflict_id = format!("{entity_id}-conflict-{}", state.seq + 1);
                        let mut conflict_item = existing.clone();
                        conflict_item.item.id = conflict_id.clone();
                        conflict_item.item.title = format!(
                            "{} (Conflict 2026-12-15 12:00)",
                            data.get("title")
                                .and_then(Value::as_str)
                                .unwrap_or(&existing.item.title)
                        );
                        conflict_item.item.content_inline = data
                            .get("content_inline")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                            .or_else(|| existing.item.content_inline.clone());
                        conflict_item.item.revision = 1;
                        conflict_item.item.updated_at = 5_000;
                        state
                            .items
                            .insert(conflict_id.clone(), conflict_item.clone());
                        let seq = state.next_seq();
                        state.sync_log.push(SyncLogEntry {
                            seq,
                            entity_type: SyncEntityType::Item,
                            entity_id: conflict_id.clone(),
                            op: SyncOp::Upsert,
                            payload: Some(json!({ "conflict_of": entity_id })),
                            created_at: 5_000,
                        });
                        let res = json!({
                            "client_mutation_id": m.client_mutation_id,
                            "status": "conflict",
                            "replayed": false,
                            "entity_type": "item",
                            "entity_id": entity_id,
                            "op": "upsert",
                            "seq": seq,
                            "base_revision": base_rev,
                            "current_revision": existing.item.revision,
                            "conflict_item_id": conflict_id,
                            "conflict_item": conflict_item,
                            "current_item": existing,
                            "conflict": {
                                "reason": "revision_mismatch",
                                "base_revision": base_rev,
                                "current_revision": existing.item.revision,
                                "conflict_item_id": conflict_id,
                                "conflict_item": conflict_item,
                                "current_item": existing,
                            }
                        });
                        state
                            .applied_mutations
                            .insert(m.client_mutation_id.clone(), res.clone());
                        conflicts.push(res.clone());
                        results.push(res);
                        if state.force_http_409 {
                            let body = SyncPushResponse {
                                results,
                                conflicts,
                                latest_seq: state.seq,
                            };
                            return MockHttpResponse::json(
                                409,
                                &serde_json::to_value(body).unwrap(),
                            );
                        }
                    } else {
                        let mut updated = existing;
                        if let Some(title) = data.get("title").and_then(Value::as_str) {
                            updated.item.title = title.to_owned();
                        }
                        if let Some(content_val) = data.get("content_inline") {
                            updated.item.content_inline =
                                content_val.as_str().map(ToOwned::to_owned);
                            updated.item.byte_size =
                                updated.item.content_inline.as_deref().map_or(0, str::len) as u64;
                        }
                        if let Some(blob_val) = data.get("blob_sha256") {
                            if let Some(sha) = blob_val.as_str() {
                                let Some((blob_bytes, _)) = state.blobs.get(sha) else {
                                    return MockHttpResponse::json(
                                        404,
                                        &json!({ "error": "Referenced blob not found" }),
                                    );
                                };
                                updated.item.blob_sha256 = Some(sha.to_owned());
                                updated.item.byte_size = blob_bytes.len() as u64;
                            } else if blob_val.is_null() {
                                updated.item.blob_sha256 = None;
                            }
                        }
                        if let Some(mime) = data.get("mime_type").and_then(Value::as_str) {
                            updated.item.mime_type = mime.to_owned();
                        }
                        if let Some(mode_val) = data.get("encryption_mode")
                            && let Ok(mode) =
                                serde_json::from_value::<EncryptionMode>(mode_val.clone())
                        {
                            updated.item.encryption_mode = mode;
                        }
                        if let Some(meta_val) = data.get("encryption_meta") {
                            updated.item.encryption_meta = if meta_val.is_null() {
                                None
                            } else {
                                Some(meta_val.clone())
                            };
                        }
                        if let Some(ai_val) = data.get("ai_index_status")
                            && let Ok(status) =
                                serde_json::from_value::<AiIndexStatus>(ai_val.clone())
                        {
                            updated.item.ai_index_status = status;
                        }
                        if let Some(folder_val) = data.get("folder_id") {
                            updated.item.folder_id = folder_val.as_str().map(ToOwned::to_owned);
                        }
                        if let Some(meta_val) = data.get("metadata") {
                            updated.item.metadata = meta_val.clone();
                        }
                        if let Some(pinned) = data.get("pinned").and_then(Value::as_bool) {
                            updated.item.pinned = pinned;
                        }
                        updated.item.revision += 1;
                        updated.item.updated_at = 4_000;
                        let seq = state.next_seq();
                        state.items.insert(entity_id.clone(), updated.clone());
                        state
                            .revisions
                            .entry(entity_id.clone())
                            .or_default()
                            .push(json!({
                                "id": format!("rev-{entity_id}-{}", updated.item.revision),
                                "item_id": entity_id,
                                "revision": updated.item.revision,
                                "kind": updated.item.kind,
                                "mime_type": updated.item.mime_type,
                                "title": updated.item.title,
                                "content_inline": updated.item.content_inline,
                                "blob_sha256": updated.item.blob_sha256,
                                "metadata": updated.item.metadata,
                                "encryption_mode": updated.item.encryption_mode,
                                "encryption_meta": updated.item.encryption_meta,
                                "actor": "sync",
                                "created_at": 4_000
                            }));
                        state.sync_log.push(SyncLogEntry {
                            seq,
                            entity_type: SyncEntityType::Item,
                            entity_id: entity_id.clone(),
                            op: SyncOp::Upsert,
                            payload: Some(json!({ "revision": updated.item.revision })),
                            created_at: 4_000,
                        });
                        let mut res = json!({
                            "client_mutation_id": m.client_mutation_id,
                            "status": "applied",
                            "replayed": false,
                            "entity_type": "item",
                            "entity_id": entity_id,
                            "op": "upsert",
                            "seq": seq,
                        });
                        if !state.omit_push_item_payloads {
                            res["revision"] = json!(updated.item.revision);
                            res["item"] = serde_json::to_value(&updated).unwrap();
                        }
                        state
                            .applied_mutations
                            .insert(m.client_mutation_id.clone(), res.clone());
                        results.push(res);
                    }
                } else {
                    let kind_str = data
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("markdown");
                    let kind: ItemKind =
                        serde_json::from_value(Value::String(kind_str.to_owned())).unwrap();
                    let title = data
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let content_inline = data
                        .get("content_inline")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let folder_id = data
                        .get("folder_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    if let Some(ref fid) = folder_id
                        && !state
                            .folders
                            .get(fid)
                            .is_some_and(|f| f.deleted_at.is_none())
                    {
                        return MockHttpResponse::json(
                            404,
                            &json!({ "error": "Folder not found" }),
                        );
                    }
                    let blob_sha256 = data
                        .get("blob_sha256")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let blob_byte_size = if let Some(ref sha) = blob_sha256 {
                        let Some((blob_bytes, _)) = state.blobs.get(sha) else {
                            return MockHttpResponse::json(
                                404,
                                &json!({ "error": "Referenced blob not found" }),
                            );
                        };
                        Some(blob_bytes.len() as u64)
                    } else {
                        None
                    };
                    let mime_type = data
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| kind.default_mime_type().to_owned());
                    let byte_size = blob_byte_size
                        .unwrap_or_else(|| content_inline.as_deref().map_or(0, str::len) as u64);
                    let encryption_mode = data
                        .get("encryption_mode")
                        .and_then(|v| serde_json::from_value::<EncryptionMode>(v.clone()).ok())
                        .unwrap_or(EncryptionMode::None);
                    let encryption_meta = data
                        .get("encryption_meta")
                        .and_then(|v| if v.is_null() { None } else { Some(v.clone()) });
                    let ai_index_status = data
                        .get("ai_index_status")
                        .and_then(|v| serde_json::from_value::<AiIndexStatus>(v.clone()).ok())
                        .unwrap_or(AiIndexStatus::Pending);
                    let metadata = data.get("metadata").cloned().unwrap_or_else(|| json!({}));
                    let pinned = data.get("pinned").and_then(Value::as_bool).unwrap_or(false);
                    let created = ItemDetail {
                        item: Item {
                            id: entity_id.clone(),
                            folder_id,
                            kind,
                            mime_type,
                            title,
                            content_inline,
                            blob_sha256,
                            blob_url: None,
                            byte_size,
                            metadata,
                            extracted_text: None,
                            encryption_mode,
                            encryption_meta,
                            ai_index_status,
                            revision: 1,
                            pinned,
                            created_at: 1_000,
                            updated_at: 1_000,
                            deleted_at: None,
                        },
                        tags: Vec::new(),
                        backlinks: Vec::new(),
                        outgoing_links: Vec::new(),
                    };
                    let seq = state.next_seq();
                    state.items.insert(entity_id.clone(), created.clone());
                    state
                        .revisions
                        .entry(entity_id.clone())
                        .or_default()
                        .push(json!({
                            "id": format!("rev-{entity_id}-1"),
                            "item_id": entity_id,
                            "revision": 1,
                            "kind": created.item.kind,
                            "mime_type": created.item.mime_type,
                            "title": created.item.title,
                            "content_inline": created.item.content_inline,
                            "blob_sha256": created.item.blob_sha256,
                            "metadata": created.item.metadata,
                            "encryption_mode": created.item.encryption_mode,
                            "encryption_meta": created.item.encryption_meta,
                            "actor": "sync",
                            "created_at": 1_000
                        }));
                    state.sync_log.push(SyncLogEntry {
                        seq,
                        entity_type: SyncEntityType::Item,
                        entity_id: entity_id.clone(),
                        op: SyncOp::Upsert,
                        payload: Some(json!({ "revision": 1 })),
                        created_at: 1_000,
                    });
                    let mut res = json!({
                        "client_mutation_id": m.client_mutation_id,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "item",
                        "entity_id": entity_id,
                        "op": "upsert",
                        "seq": seq,
                    });
                    if !state.omit_push_item_payloads {
                        res["revision"] = json!(1);
                        res["item"] = serde_json::to_value(&created).unwrap();
                    }
                    state
                        .applied_mutations
                        .insert(m.client_mutation_id.clone(), res.clone());
                    results.push(res);
                }
            }
            SyncEntityType::Folder => {
                if m.op == SyncOp::Delete {
                    let permanent = m.permanent.unwrap_or(false);
                    let seq = state.next_seq();
                    if permanent {
                        state.folders.remove(&entity_id);
                    } else if let Some(existing) = state.folders.get_mut(&entity_id) {
                        existing.deleted_at = Some(9_999);
                    }
                    state.sync_log.push(SyncLogEntry {
                        seq,
                        entity_type: SyncEntityType::Folder,
                        entity_id: entity_id.clone(),
                        op: SyncOp::Delete,
                        payload: Some(json!({ "permanent": permanent })),
                        created_at: 9_999,
                    });
                    let res = json!({
                        "client_mutation_id": m.client_mutation_id,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "folder",
                        "entity_id": entity_id,
                        "op": "delete",
                        "seq": seq,
                        "permanent": permanent,
                        "deleted_at": 9_999
                    });
                    state
                        .applied_mutations
                        .insert(m.client_mutation_id.clone(), res.clone());
                    results.push(res);
                    continue;
                }
                let existing = state.folders.get(&entity_id).cloned();
                let name = data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| existing.as_ref().map(|f| f.name.clone()))
                    .unwrap_or_else(|| "Folder".to_owned());
                let parent_id = if data.get("parent_id").is_some() {
                    data.get("parent_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                } else {
                    existing.as_ref().and_then(|f| f.parent_id.clone())
                };
                let icon = if data.get("icon").is_some() {
                    data.get("icon")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                } else {
                    existing.as_ref().and_then(|f| f.icon.clone())
                };
                let sort_order = data
                    .get("sort_order")
                    .and_then(Value::as_i64)
                    .or_else(|| existing.as_ref().map(|f| f.sort_order))
                    .unwrap_or(0);
                let is_vault = data
                    .get("is_vault")
                    .and_then(Value::as_bool)
                    .or_else(|| existing.as_ref().map(|f| f.is_vault))
                    .unwrap_or(false);
                let ai_index_policy = data
                    .get("ai_index_policy")
                    .and_then(|v| serde_json::from_value::<AiIndexPolicy>(v.clone()).ok())
                    .or_else(|| existing.as_ref().map(|f| f.ai_index_policy))
                    .unwrap_or(AiIndexPolicy::Inherit);
                let folder = Folder {
                    id: entity_id.clone(),
                    parent_id,
                    name,
                    icon,
                    sort_order,
                    is_vault,
                    ai_index_policy,
                    created_at: existing.as_ref().map_or(1_000, |f| f.created_at),
                    updated_at: 2_000,
                    deleted_at: None,
                };
                let seq = state.next_seq();
                state.folders.insert(entity_id.clone(), folder.clone());
                state.sync_log.push(SyncLogEntry {
                    seq,
                    entity_type: SyncEntityType::Folder,
                    entity_id: entity_id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_000,
                });
                let res = json!({
                    "client_mutation_id": m.client_mutation_id,
                    "status": "applied",
                    "replayed": false,
                    "entity_type": "folder",
                    "entity_id": entity_id,
                    "op": "upsert",
                    "seq": seq,
                    "folder": folder
                });
                state
                    .applied_mutations
                    .insert(m.client_mutation_id.clone(), res.clone());
                results.push(res);
            }
            SyncEntityType::Tag => {
                if m.op == SyncOp::Delete {
                    let permanent = m.permanent.unwrap_or(false);
                    let seq = state.next_seq();
                    if permanent {
                        state.tags.remove(&entity_id);
                    } else if let Some(existing) = state.tags.get_mut(&entity_id) {
                        existing.deleted_at = Some(9_999);
                    }
                    state.sync_log.push(SyncLogEntry {
                        seq,
                        entity_type: SyncEntityType::Tag,
                        entity_id: entity_id.clone(),
                        op: SyncOp::Delete,
                        payload: Some(json!({ "permanent": permanent })),
                        created_at: 9_999,
                    });
                    let res = json!({
                        "client_mutation_id": m.client_mutation_id,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "tag",
                        "entity_id": entity_id,
                        "op": "delete",
                        "seq": seq,
                        "permanent": permanent,
                        "deleted_at": 9_999
                    });
                    state
                        .applied_mutations
                        .insert(m.client_mutation_id.clone(), res.clone());
                    results.push(res);
                    continue;
                }
                let name = data
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tag")
                    .to_owned();
                let color = data
                    .get("color")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let tag = Tag {
                    id: entity_id.clone(),
                    name,
                    color,
                    created_at: 1_000,
                    deleted_at: None,
                };
                let seq = state.next_seq();
                state.tags.insert(entity_id.clone(), tag.clone());
                state.sync_log.push(SyncLogEntry {
                    seq,
                    entity_type: SyncEntityType::Tag,
                    entity_id: entity_id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_000,
                });
                let res = json!({
                    "client_mutation_id": m.client_mutation_id,
                    "status": "applied",
                    "replayed": false,
                    "entity_type": "tag",
                    "entity_id": entity_id,
                    "op": "upsert",
                    "seq": seq,
                    "tag": tag
                });
                state
                    .applied_mutations
                    .insert(m.client_mutation_id.clone(), res.clone());
                results.push(res);
            }
            SyncEntityType::Config => {
                if let Some(existing) = state.configs.get(&entity_id).cloned() {
                    let base_rev = m.base_revision.unwrap_or(0);
                    if base_rev != existing.revision {
                        let res = json!({
                            "client_mutation_id": m.client_mutation_id,
                            "status": "conflict",
                            "replayed": false,
                            "entity_type": "config",
                            "entity_id": entity_id,
                            "op": "upsert",
                            "seq": Value::Null,
                            "base_revision": base_rev,
                            "current_revision": existing.revision,
                            "current_entry": existing,
                            "conflict": {
                                "reason": "revision_mismatch",
                                "base_revision": base_rev,
                                "current_revision": existing.revision,
                                "current_entry": existing
                            }
                        });
                        state
                            .applied_mutations
                            .insert(m.client_mutation_id.clone(), res.clone());
                        conflicts.push(res.clone());
                        results.push(res);
                        continue;
                    }
                }
                let value = data.get("value").cloned().unwrap_or(Value::Null);
                let next_rev = state.configs.get(&entity_id).map_or(1, |c| c.revision + 1);
                let entry = ConfigEntry {
                    key: entity_id.clone(),
                    value,
                    revision: next_rev,
                    updated_at: 2_000,
                };
                let seq = state.next_seq();
                state.configs.insert(entity_id.clone(), entry.clone());
                state.sync_log.push(SyncLogEntry {
                    seq,
                    entity_type: SyncEntityType::Config,
                    entity_id: entity_id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 2_000,
                });
                let res = json!({
                    "client_mutation_id": m.client_mutation_id,
                    "status": "applied",
                    "replayed": false,
                    "entity_type": "config",
                    "entity_id": entity_id,
                    "op": "upsert",
                    "seq": seq,
                    "revision": next_rev,
                    "entry": entry
                });
                state
                    .applied_mutations
                    .insert(m.client_mutation_id.clone(), res.clone());
                results.push(res);
            }
        }
    }

    let resp = SyncPushResponse {
        results,
        conflicts,
        latest_seq: state.seq,
    };
    if state.drop_next_push_response {
        state.drop_next_push_response = false;
        return MockHttpResponse::json(503, &json!({ "error": "response lost after commit" }));
    }
    MockHttpResponse::json(200, &serde_json::to_value(resp).unwrap())
}

fn handle_blob_presign(state: &mut MockState, body: &[u8]) -> MockHttpResponse {
    let parsed: Value = serde_json::from_slice(body).unwrap();
    let sha = parsed["sha256"].as_str().unwrap().to_owned();
    let mime_type = parsed["mime_type"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_owned();
    let byte_size = parsed["byte_size"].as_u64().unwrap_or(0);
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);

    if let Some((bytes, stored_mime)) = state.blobs.get(&sha) {
        return MockHttpResponse::json(
            200,
            &json!({
                "exists": true,
                "deduplicated": true,
                "sha256": sha,
                "r2_key": r2_key,
                "upload_method": Value::Null,
                "upload_url": Value::Null,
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

    if state.omit_presign_upload_method {
        return MockHttpResponse::json(
            200,
            &json!({
                "exists": false,
                "deduplicated": false,
                "sha256": sha,
                "r2_key": r2_key,
                "mime_type": mime_type,
                "byte_size": byte_size,
                "upload_method": Value::Null,
                "upload_url": Value::Null,
                "commit_url": "/v1/blobs/commit"
            }),
        );
    }

    let threshold = state.multipart_threshold_bytes.unwrap_or(20 * 1024 * 1024);
    if byte_size > threshold {
        let part_size = state.multipart_part_size_bytes.unwrap_or(5 * 1024 * 1024);
        return MockHttpResponse::json(
            200,
            &json!({
                "exists": false,
                "deduplicated": false,
                "sha256": sha,
                "r2_key": r2_key,
                "mime_type": mime_type,
                "byte_size": byte_size,
                "upload_method": "MULTIPART",
                "upload_url": Value::Null,
                "commit_url": "/v1/blobs/commit",
                "multipart": {
                    "create_url": "/v1/blobs/multipart/create",
                    "part_size_bytes": part_size,
                    "threshold_bytes": threshold
                }
            }),
        );
    }

    let upload_url = state
        .external_upload_url
        .clone()
        .unwrap_or_else(|| format!("/v1/blobs/upload/{sha}"));
    MockHttpResponse::json(
        200,
        &json!({
            "exists": false,
            "deduplicated": false,
            "sha256": sha,
            "r2_key": r2_key,
            "mime_type": mime_type,
            "byte_size": byte_size,
            "upload_method": "PUT",
            "upload_url": upload_url,
            "commit_url": "/v1/blobs/commit"
        }),
    )
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                char::from(bytes[i + 1]).to_digit(16),
                char::from(bytes[i + 2]).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn handle_multipart_create(state: &mut MockState, body: &[u8]) -> MockHttpResponse {
    let parsed: Value = serde_json::from_slice(body).unwrap();
    let sha = parsed["sha256"].as_str().unwrap().to_owned();
    let mime_type = parsed["mime_type"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_owned();
    let byte_size = parsed["byte_size"].as_u64().unwrap_or(0);
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);

    if let Some((bytes, stored_mime)) = state.blobs.get(&sha) {
        return MockHttpResponse::json(
            200,
            &json!({
                "deduplicated": true,
                "exists": true,
                "upload_id": Value::Null,
                "key": r2_key,
                "r2_key": r2_key,
                "sha256": sha,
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

    if state.staged_r2.contains_key(&sha) {
        return MockHttpResponse::json(
            200,
            &json!({
                "deduplicated": true,
                "exists": true,
                "upload_id": Value::Null,
                "key": r2_key,
                "r2_key": r2_key,
                "sha256": sha
            }),
        );
    }

    state.multipart_upload_seq += 1;
    let upload_id = state
        .forced_multipart_upload_id
        .take()
        .unwrap_or_else(|| format!("mp-upload-{}", state.multipart_upload_seq));
    state.multipart_uploads.insert(
        upload_id.clone(),
        MockMultipartUpload {
            sha256: sha.clone(),
            mime_type,
            expected_byte_size: byte_size,
            parts: HashMap::new(),
        },
    );

    MockHttpResponse::json(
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

fn handle_multipart_part(
    state: &mut MockState,
    path: &str,
    query: &str,
    body: &[u8],
) -> MockHttpResponse {
    let rest = path.trim_start_matches("/v1/blobs/multipart/");
    let Some((raw_upload_id, raw_part_num)) = rest.rsplit_once("/part/") else {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid multipart part path" }));
    };
    let upload_id = percent_decode(raw_upload_id);
    let Ok(part_number) = raw_part_num.parse::<u32>() else {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid partNumber" }));
    };
    let params = parse_query_params(query);
    let sha = params.get("sha256").map(String::as_str).unwrap_or("");

    if let Some((fail_part, _)) = state.queued_part_failures.front()
        && *fail_part == part_number
    {
        let (_, resp) = state.queued_part_failures.pop_front().unwrap();
        return resp;
    }

    let Some(upload) = state.multipart_uploads.get_mut(&upload_id) else {
        return MockHttpResponse::json(404, &json!({ "error": "Multipart upload not found" }));
    };
    if upload.sha256 != sha {
        return MockHttpResponse::json(400, &json!({ "error": "sha256 mismatch" }));
    }
    let etag = format!("etag-{part_number}-{}", sha256_hex(body));
    upload
        .parts
        .insert(part_number, (etag.clone(), body.to_vec()));
    MockHttpResponse::json(
        200,
        &json!({
            "part_number": part_number,
            "etag": etag
        }),
    )
}

fn handle_multipart_complete(state: &mut MockState, path: &str, body: &[u8]) -> MockHttpResponse {
    let rest = path.trim_start_matches("/v1/blobs/multipart/");
    let raw_upload_id = rest.trim_end_matches("/complete");
    let upload_id = percent_decode(raw_upload_id);

    if let Some(resp) = state.queued_complete_failures.pop_front() {
        return resp;
    }

    let parsed: Value = serde_json::from_slice(body).unwrap();
    let sha = parsed["sha256"].as_str().unwrap().to_owned();
    let mime_override = parsed
        .get("mime_type")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let byte_size_override = parsed.get("byte_size").and_then(Value::as_u64);
    let parts_req = parsed["parts"].as_array().cloned().unwrap_or_default();

    let Some(upload) = state.multipart_uploads.remove(&upload_id) else {
        return MockHttpResponse::json(404, &json!({ "error": "Multipart upload not found" }));
    };
    if upload.sha256 != sha {
        return MockHttpResponse::json(422, &json!({ "error": "SHA-256 mismatch" }));
    }

    let mut ordered: Vec<(u32, String)> = parts_req
        .iter()
        .map(|p| {
            (
                p["part_number"].as_u64().unwrap() as u32,
                p["etag"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    ordered.sort_by_key(|(num, _)| *num);

    let mut assembled = Vec::new();
    for (num, etag) in ordered {
        let Some((stored_etag, part_bytes)) = upload.parts.get(&num) else {
            return MockHttpResponse::json(400, &json!({ "error": "Missing part" }));
        };
        if stored_etag != &etag {
            return MockHttpResponse::json(400, &json!({ "error": "ETag mismatch" }));
        }
        assembled.extend_from_slice(part_bytes);
    }

    if let Some(expected_len) = byte_size_override
        && assembled.len() as u64 != expected_len
    {
        return MockHttpResponse::json(422, &json!({ "error": "Blob byte_size mismatch" }));
    }
    if assembled.len() as u64 != upload.expected_byte_size {
        return MockHttpResponse::json(422, &json!({ "error": "Blob byte_size mismatch" }));
    }
    let actual_sha = sha256_hex(&assembled);
    if actual_sha != sha {
        return MockHttpResponse::json(
            422,
            &json!({ "error": "SHA-256 mismatch", "expected": sha, "actual": actual_sha }),
        );
    }

    let resolved_mime = mime_override.unwrap_or(upload.mime_type);
    let byte_len = assembled.len() as u64;
    state
        .staged_r2
        .insert(sha.clone(), (assembled, resolved_mime.clone()));
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);

    MockHttpResponse::json(
        200,
        &json!({
            "sha256": sha,
            "r2_key": r2_key,
            "byte_size": byte_len,
            "mime_type": resolved_mime
        }),
    )
}

fn handle_multipart_abort(state: &mut MockState, path: &str, query: &str) -> MockHttpResponse {
    let raw_upload_id = path.trim_start_matches("/v1/blobs/multipart/");
    let upload_id = percent_decode(raw_upload_id);
    let params = parse_query_params(query);
    let sha = params.get("sha256").map(String::as_str).unwrap_or("");

    let Some(upload) = state.multipart_uploads.remove(&upload_id) else {
        return MockHttpResponse::json(404, &json!({ "error": "Multipart upload not found" }));
    };
    if upload.sha256 != sha {
        return MockHttpResponse::json(400, &json!({ "error": "sha256 mismatch" }));
    }
    state.aborted_multipart_uploads.push(upload_id.clone());
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
    MockHttpResponse::json(
        200,
        &json!({
            "aborted": true,
            "upload_id": upload_id,
            "sha256": sha,
            "r2_key": r2_key
        }),
    )
}

fn handle_blob_upload(
    state: &mut MockState,
    sha: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> MockHttpResponse {
    let actual = sha256_hex(body);
    if actual != sha {
        return MockHttpResponse::json(
            422,
            &json!({ "error": "SHA-256 mismatch", "expected": sha, "actual": actual }),
        );
    }
    let mime = headers
        .get("content-type")
        .cloned()
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);
    let dedup = state.staged_r2.contains_key(sha);
    state
        .staged_r2
        .insert(sha.to_owned(), (body.to_vec(), mime.clone()));
    MockHttpResponse::json(
        if dedup { 200 } else { 201 },
        &json!({
            "sha256": sha,
            "r2_key": r2_key,
            "byte_size": body.len(),
            "mime_type": mime,
            "deduplicated": dedup
        }),
    )
}

fn handle_blob_commit(state: &mut MockState, body: &[u8]) -> MockHttpResponse {
    let parsed: Value = serde_json::from_slice(body).unwrap();
    let sha = parsed["sha256"].as_str().unwrap().to_owned();
    let mime_type = parsed["mime_type"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_owned();
    let is_encrypted = parsed["is_encrypted"].as_bool().unwrap_or(false);
    let thumb_r2_key = parsed
        .get("thumb_r2_key")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let r2_key = format!("blobs/{}/{}/{sha}", &sha[0..2], &sha[2..4]);

    let Some((staged_bytes, _)) = state.staged_r2.get(&sha).cloned() else {
        return MockHttpResponse::json(
            404,
            &json!({ "error": "Uploaded blob object not found in R2" }),
        );
    };
    if let Some(expected_len) = parsed.get("byte_size").and_then(Value::as_u64)
        && expected_len != staged_bytes.len() as u64
    {
        return MockHttpResponse::json(422, &json!({ "error": "Blob byte_size mismatch" }));
    }
    let dedup = state.blobs.contains_key(&sha);
    state
        .blobs
        .insert(sha.clone(), (staged_bytes.clone(), mime_type.clone()));
    MockHttpResponse::json(
        if dedup { 200 } else { 201 },
        &json!({
            "sha256": sha,
            "r2_key": r2_key,
            "mime_type": mime_type,
            "byte_size": staged_bytes.len(),
            "is_encrypted": is_encrypted,
            "thumb_r2_key": thumb_r2_key,
            "created_at": 1_000,
            "deduplicated": dedup
        }),
    )
}

fn handle_thumb_put(
    state: &mut MockState,
    sha: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> MockHttpResponse {
    if !BlobMeta::is_valid_sha256(sha) {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid sha256" }));
    }
    if body.is_empty() {
        return MockHttpResponse::json(
            400,
            &json!({ "error": "Thumbnail payload must not be empty" }),
        );
    }
    let mime = headers
        .get("content-type")
        .cloned()
        .unwrap_or_else(|| "image/webp".to_owned());
    let r2_key = format!("thumbs/{}/{}/{sha}.webp", &sha[0..2], &sha[2..4]);
    let etag = format!("\"thumb-{}\"", sha256_hex(body));
    let existed = state.thumbs.contains_key(sha);
    state
        .thumbs
        .insert(sha.to_owned(), (body.to_vec(), mime.clone(), etag.clone()));
    MockHttpResponse::json(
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

fn handle_thumb_get(state: &MockState, sha: &str) -> MockHttpResponse {
    if !BlobMeta::is_valid_sha256(sha) {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid sha256" }));
    }
    let Some((bytes, mime, etag)) = state.thumbs.get(sha) else {
        return MockHttpResponse::json(404, &json!({ "error": "Thumbnail not found" }));
    };
    let mut resp = MockHttpResponse::bytes(200, mime, bytes.clone());
    resp.headers.push(("ETag".to_owned(), etag.clone()));
    resp
}

fn handle_blob_get(state: &MockState, sha: &str, range_header: Option<&str>) -> MockHttpResponse {
    let Some((bytes, mime)) = state.blobs.get(sha) else {
        return MockHttpResponse::json(404, &json!({ "error": "Blob not found" }));
    };

    if let Some(range) = range_header {
        let total = bytes.len();
        if total == 0 {
            return MockHttpResponse {
                status: 416,
                headers: vec![
                    ("Content-Range".to_owned(), "bytes */0".to_owned()),
                    ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                ],
                body: Vec::new(),
            };
        }
        let spec = range.trim().strip_prefix("bytes=").unwrap_or("");
        let (start_str, end_str) = spec.split_once('-').unwrap_or(("", ""));
        let parsed = if start_str.is_empty() {
            end_str.parse::<usize>().ok().and_then(|suffix| {
                if suffix == 0 {
                    None
                } else {
                    Some((total.saturating_sub(suffix), total - 1))
                }
            })
        } else {
            start_str.parse::<usize>().ok().and_then(|start| {
                if start >= total {
                    None
                } else if end_str.is_empty() {
                    Some((start, total - 1))
                } else {
                    end_str.parse::<usize>().ok().and_then(|raw_end| {
                        if raw_end < start {
                            None
                        } else {
                            Some((start, raw_end.min(total - 1)))
                        }
                    })
                }
            })
        };
        let Some((start, end)) = parsed else {
            return MockHttpResponse {
                status: 416,
                headers: vec![
                    ("Content-Range".to_owned(), format!("bytes */{total}")),
                    ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                ],
                body: Vec::new(),
            };
        };
        let slice = bytes[start..=end].to_vec();
        return MockHttpResponse {
            status: 206,
            headers: vec![
                ("Content-Type".to_owned(), mime.clone()),
                (
                    "Content-Range".to_owned(),
                    format!("bytes {start}-{end}/{total}"),
                ),
                ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                ("ETag".to_owned(), format!("\"{sha}\"")),
            ],
            body: slice,
        };
    }

    let mut resp = MockHttpResponse::bytes(200, mime, bytes.clone());
    resp.headers
        .push(("Accept-Ranges".to_owned(), "bytes".to_owned()));
    resp.headers.push(("ETag".to_owned(), format!("\"{sha}\"")));
    resp
}

fn make_item(
    id: &str,
    folder_id: Option<&str>,
    title: &str,
    body: &str,
    rev: u64,
    deleted_at: Option<i64>,
) -> ItemDetail {
    ItemDetail {
        item: Item {
            id: id.to_owned(),
            folder_id: folder_id.map(ToOwned::to_owned),
            kind: ItemKind::Markdown,
            mime_type: "text/markdown".to_owned(),
            title: title.to_owned(),
            content_inline: Some(body.to_owned()),
            blob_sha256: None,
            blob_url: None,
            byte_size: body.len() as u64,
            metadata: json!({}),
            extracted_text: None,
            encryption_mode: EncryptionMode::None,
            encryption_meta: None,
            ai_index_status: AiIndexStatus::Pending,
            revision: rev,
            pinned: false,
            created_at: 1_000,
            updated_at: 1_000 + rev as i64,
            deleted_at,
        },
        tags: Vec::new(),
        backlinks: Vec::new(),
        outgoing_links: Vec::new(),
    }
}

fn handle_graph(state: &MockState, query: &str) -> MockHttpResponse {
    let params = parse_query_params(query);
    if let Some(ref raw) = state.graph_override {
        return MockHttpResponse::json(200, raw);
    }
    let folder_filter = params.get("folder_id").map(String::as_str);
    if folder_filter == Some("forbidden-folder") {
        return MockHttpResponse::json(
            403,
            &json!({ "error": "Forbidden", "message": "Folder access denied" }),
        );
    }
    let mut nodes = Vec::new();
    let mut node_ids = std::collections::HashSet::new();
    for detail in state.items.values() {
        if detail.item.deleted_at.is_some() {
            continue;
        }
        if let Some(fid) = folder_filter
            && detail.item.folder_id.as_deref() != Some(fid)
        {
            continue;
        }
        node_ids.insert(detail.item.id.clone());
        nodes.push(json!({
            "id": detail.item.id,
            "title": detail.item.title,
            "kind": detail.item.kind,
            "folder_id": detail.item.folder_id,
            "pinned": detail.item.pinned,
            "updated_at": detail.item.updated_at
        }));
    }
    let mut edges = Vec::new();
    for detail in state.items.values() {
        if !node_ids.contains(&detail.item.id) {
            continue;
        }
        for edge in &detail.outgoing_links {
            if node_ids.contains(&edge.target_item_id) {
                edges.push(json!({
                    "source": edge.source_item_id,
                    "target": edge.target_item_id,
                    "link_type": edge.link_type,
                    "context_snippet": edge.context_snippet
                }));
            }
        }
    }
    MockHttpResponse::json(200, &json!({ "nodes": nodes, "edges": edges }))
}

fn handle_remote_search(state: &MockState, body: &[u8]) -> MockHttpResponse {
    if let Some(ref raw) = state.search_override {
        return MockHttpResponse::json(200, raw);
    }
    let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
    let query = parsed["query"].as_str().unwrap_or("").trim().to_owned();
    let mode = parsed["mode"].as_str().unwrap_or("hybrid");
    if !matches!(mode, "hybrid" | "keyword" | "semantic") {
        return MockHttpResponse::json(400, &json!({ "error": format!("invalid mode: {mode}") }));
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
    if let Some(ref all_hits) = state.search_results_override {
        let total = all_hits.len();
        let page: Vec<Value> = all_hits.iter().skip(offset).take(limit).cloned().collect();
        return MockHttpResponse::json(
            200,
            &json!({
                "query": query,
                "mode_requested": mode,
                "mode_used": mode_used,
                "degraded": false,
                "total": total,
                "limit": limit,
                "offset": offset,
                "results": page
            }),
        );
    }
    let mut hits = Vec::new();
    for detail in state.items.values() {
        if detail.item.deleted_at.is_some() || detail.item.encryption_mode != EncryptionMode::None {
            continue;
        }
        if let Some(fid) = folder_filter
            && detail.item.folder_id.as_deref() != Some(fid)
        {
            continue;
        }
        if let Some(k) = kind_filter
            && detail.item.kind.as_str() != k
        {
            continue;
        }
        let hay = format!(
            "{} {}",
            detail.item.title,
            detail.item.content_inline.as_deref().unwrap_or("")
        );
        if mode == "semantic" || hay.to_lowercase().contains(&query.to_lowercase()) {
            let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
            hits.push(json!({
                "item_id": detail.item.id,
                "title": detail.item.title,
                "kind": detail.item.kind,
                "mime_type": detail.item.mime_type,
                "folder_id": detail.item.folder_id,
                "snippet": detail.item.content_inline.clone().unwrap_or_default(),
                "score": 0.91,
                "fts_rank": if mode == "semantic" { Value::Null } else { json!(1) },
                "vector_rank": if mode == "keyword" { Value::Null } else { json!(1) },
                "vector_score": if mode == "keyword" { Value::Null } else { json!(0.88) },
                "tags": tag_names,
                "created_at": detail.item.created_at,
                "updated_at": detail.item.updated_at
            }));
        }
    }
    let total = hits.len();
    let page: Vec<Value> = hits.into_iter().skip(offset).take(limit).collect();
    MockHttpResponse::json(
        200,
        &json!({
            "query": query,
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

fn handle_ai_status(state: &MockState, item_id: &str) -> MockHttpResponse {
    if let Some(override_resp) = state.ai_status_overrides.get(item_id) {
        return override_resp.clone();
    }
    let Some(detail) = state.items.get(item_id) else {
        return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
    };
    if detail.item.deleted_at.is_some() {
        return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
    }
    if detail.item.encryption_mode != EncryptionMode::None {
        return MockHttpResponse::json(
            403,
            &json!({
                "error": "Forbidden",
                "message": "Encrypted vault items are excluded from AI indexing"
            }),
        );
    }
    MockHttpResponse::json(
        200,
        &json!({
            "item_id": detail.item.id,
            "ai_index_status": detail.item.ai_index_status,
            "ai_enabled": true,
            "policy_reason": null,
            "revision": detail.item.revision,
            "updated_at": detail.item.updated_at
        }),
    )
}

fn handle_ai_reindex(state: &MockState, item_id: &str) -> MockHttpResponse {
    if let Some(override_resp) = state.ai_reindex_overrides.get(item_id) {
        return override_resp.clone();
    }
    let Some(detail) = state.items.get(item_id) else {
        return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
    };
    if detail.item.deleted_at.is_some() {
        return MockHttpResponse::json(404, &json!({ "error": "Item not found" }));
    }
    if detail.item.encryption_mode != EncryptionMode::None {
        return MockHttpResponse::json(
            403,
            &json!({
                "error": "Forbidden",
                "message": "Encrypted vault items cannot be AI indexed"
            }),
        );
    }
    MockHttpResponse::json(
        202,
        &json!({
            "item_id": detail.item.id,
            "queued": true,
            "ai_index_status": "pending"
        }),
    )
}

fn handle_config_get(state: &MockState, key: &str) -> MockHttpResponse {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid config key" }));
    }
    let Some(entry) = state.configs.get(trimmed) else {
        return MockHttpResponse::json(404, &json!({ "error": "Config entry not found" }));
    };
    let mut resp = MockHttpResponse::json(200, &serde_json::to_value(entry).unwrap());
    resp.headers
        .push(("ETag".to_owned(), format!("\"{}\"", entry.revision)));
    resp
}

fn handle_config_put(state: &mut MockState, key: &str, body: &[u8]) -> MockHttpResponse {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid config key" }));
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return MockHttpResponse::json(400, &json!({ "error": "Invalid JSON body" }));
    };
    let Some(value) = parsed.get("value").cloned() else {
        return MockHttpResponse::json(400, &json!({ "error": "Config value is required" }));
    };
    let base_revision = parsed.get("base_revision").and_then(Value::as_u64);
    if let Some(0) = base_revision {
        return MockHttpResponse::json(400, &json!({ "error": "base_revision must be >= 1" }));
    }
    let updated_at = 5_000 + state.seq as i64;
    if let Some(existing) = state.configs.get(trimmed).cloned() {
        if let Some(base_rev) = base_revision
            && base_rev != existing.revision
        {
            let body_json = if state.config_conflict_etag_only {
                json!({ "error": "Config revision conflict" })
            } else {
                json!({
                    "error": "Config revision conflict",
                    "current_revision": existing.revision,
                    "base_revision": base_rev
                })
            };
            let mut resp = MockHttpResponse::json(409, &body_json);
            resp.headers
                .push(("ETag".to_owned(), format!("\"{}\"", existing.revision)));
            return resp;
        }
        let next_rev = existing.revision + 1;
        let next_entry = ConfigEntry {
            key: trimmed.to_owned(),
            value,
            revision: next_rev,
            updated_at,
        };
        state.configs.insert(trimmed.to_owned(), next_entry.clone());
        let mut resp = MockHttpResponse::json(200, &serde_json::to_value(&next_entry).unwrap());
        resp.headers
            .push(("ETag".to_owned(), format!("\"{next_rev}\"")));
        resp
    } else {
        if base_revision.is_some() {
            return MockHttpResponse::json(
                409,
                &json!({ "error": "Config entry not found for base_revision" }),
            );
        }
        let entry = ConfigEntry {
            key: trimmed.to_owned(),
            value,
            revision: 1,
            updated_at,
        };
        state.configs.insert(trimmed.to_owned(), entry.clone());
        let mut resp = MockHttpResponse::json(200, &serde_json::to_value(&entry).unwrap());
        resp.headers.push(("ETag".to_owned(), "\"1\"".to_owned()));
        resp
    }
}

#[tokio::test]
async fn delta_pull_paginates_handles_entities_fk_order_and_advances_seq_atomically() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let parent_folder = Folder {
        id: "fld-parent".to_owned(),
        parent_id: None,
        name: "Parent".to_owned(),
        icon: None,
        sort_order: 0,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let child_folder = Folder {
        id: "fld-child".to_owned(),
        parent_id: Some("fld-parent".to_owned()),
        name: "Child".to_owned(),
        icon: None,
        sort_order: 1,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_001,
        updated_at: 1_001,
        deleted_at: None,
    };
    let tag = Tag {
        id: "tag-rust".to_owned(),
        name: "rust".to_owned(),
        color: Some("#aa5500".to_owned()),
        created_at: 1_002,
        deleted_at: None,
    };

    let blob_bytes = b"binary media attachment".to_vec();
    let blob_sha = sha256_hex(&blob_bytes);
    let mut item_with_blob =
        make_item("item-1", Some("fld-child"), "Note 1", "hello sync", 1, None);
    item_with_blob.item.blob_sha256 = Some(blob_sha.clone());
    item_with_blob.item.blob_url = Some(format!("/v1/blobs/{blob_sha}"));
    item_with_blob.tags = vec![TagSummary {
        id: tag.id.clone(),
        name: tag.name.clone(),
        color: tag.color.clone(),
    }];

    let item_soft_del = make_item(
        "item-soft-del",
        Some("fld-parent"),
        "Soft Del",
        "gone to trash",
        2,
        Some(2_500),
    );

    let cfg = ConfigEntry {
        key: "theme.active".to_owned(),
        value: json!("nord"),
        revision: 1,
        updated_at: 1_500,
    };

    {
        let mut s = server.state.lock().unwrap();
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 0,
            latest_seq: 2,
            has_more: true,
            entries: vec![
                SyncLogEntry {
                    seq: 1,
                    entity_type: SyncEntityType::Folder,
                    entity_id: child_folder.id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_001,
                },
                SyncLogEntry {
                    seq: 2,
                    entity_type: SyncEntityType::Folder,
                    entity_id: parent_folder.id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_000,
                },
            ],
            entities: SyncDeltaEntities {
                items: vec![],
                folders: vec![child_folder.clone(), parent_folder.clone()],
                tags: vec![],
                config: vec![],
            },
        });
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 2,
            latest_seq: 6,
            has_more: false,
            entries: vec![
                SyncLogEntry {
                    seq: 3,
                    entity_type: SyncEntityType::Tag,
                    entity_id: tag.id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_002,
                },
                SyncLogEntry {
                    seq: 4,
                    entity_type: SyncEntityType::Item,
                    entity_id: item_with_blob.item.id.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_003,
                },
                SyncLogEntry {
                    seq: 5,
                    entity_type: SyncEntityType::Item,
                    entity_id: item_soft_del.item.id.clone(),
                    op: SyncOp::Delete,
                    payload: Some(json!({ "permanent": false })),
                    created_at: 2_500,
                },
                SyncLogEntry {
                    seq: 6,
                    entity_type: SyncEntityType::Config,
                    entity_id: cfg.key.clone(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 1_500,
                },
            ],
            entities: SyncDeltaEntities {
                items: vec![item_with_blob.clone(), item_soft_del.clone()],
                folders: vec![],
                tags: vec![tag.clone()],
                config: vec![cfg.clone()],
            },
        });
        s.seq = 6;
    }

    let report = pull_delta_all(
        &client,
        &storage,
        &DeltaPullConfig {
            page_limit: 2,
            folder_id: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(report.pages_fetched, 2);
    assert_eq!(report.latest_seq, 6);
    assert_eq!(storage.last_synced_seq().unwrap(), 6);
    assert_eq!(
        storage
            .get_folder("fld-child")
            .unwrap()
            .unwrap()
            .parent_id
            .as_deref(),
        Some("fld-parent")
    );
    let stored_item = storage.get_item_detail("item-1").unwrap().unwrap();
    assert_eq!(
        stored_item.item.blob_sha256.as_deref(),
        Some(blob_sha.as_str())
    );
    assert_eq!(stored_item.tags.len(), 1);
    assert!(storage.get_blob_meta(&blob_sha).unwrap().is_some());
    assert!(
        storage
            .get_item("item-soft-del")
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    assert_eq!(
        storage.get_config("theme.active").unwrap().unwrap().value,
        json!("nord")
    );

    {
        let mut s = server.state.lock().unwrap();
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 6,
            latest_seq: 8,
            has_more: false,
            entries: vec![
                SyncLogEntry {
                    seq: 7,
                    entity_type: SyncEntityType::Item,
                    entity_id: "item-1".to_owned(),
                    op: SyncOp::Delete,
                    payload: Some(json!({ "permanent": true })),
                    created_at: 3_000,
                },
                SyncLogEntry {
                    seq: 8,
                    entity_type: SyncEntityType::Config,
                    entity_id: "theme.active".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 3_001,
                },
            ],
            entities: SyncDeltaEntities::default(),
        });
        s.seq = 8;
    }

    let (page3, has_more) = pull_delta_once(&client, &storage, &DeltaPullConfig::default(), 3_000)
        .await
        .unwrap();
    assert!(!has_more);
    assert_eq!(page3.items_deleted, 1);
    assert_eq!(page3.configs_deleted, 1);
    assert_eq!(storage.last_synced_seq().unwrap(), 8);
    assert!(storage.get_item("item-1").unwrap().is_none());
    assert!(storage.get_config("theme.active").unwrap().is_none());

    server.shutdown();
}

#[tokio::test]
async fn outbox_push_batches_replays_reconciles_conflicts_and_backs_off_on_transient_errors() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.items.insert(
            "item-conflict".to_owned(),
            make_item(
                "item-conflict",
                None,
                "Server Title",
                "server winning body",
                2,
                None,
            ),
        );
        s.queued_push_failures.push_back(MockHttpResponse::json(
            503,
            &json!({ "error": "Service unavailable" }),
        ));
        s.queued_push_failures.push_back(MockHttpResponse {
            status: 429,
            headers: vec![
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("Retry-After".to_owned(), "2".to_owned()),
            ],
            body: serde_json::to_vec(&json!({ "error": "Rate limited" })).unwrap(),
        });
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-create-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-new".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "kind": "markdown",
                    "title": "Offline Created",
                    "content_inline": "offline content"
                })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-conflict-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-conflict".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({
                    "title": "Offline Draft",
                    "content_inline": "offline local edit"
                })),
                payload: None,
            },
            1_001,
        )
        .unwrap();

    let cfg = OutboxPushConfig {
        batch_size: 10,
        base_backoff_ms: 500,
        max_backoff_ms: 10_000,
        max_attempts: None,
        prune_acked: false,
    };

    let fail_503 = push_outbox_once(&client, &storage, &cfg, 1_100)
        .await
        .unwrap();
    assert_eq!(fail_503.retried_count, 2);
    let e1 = storage.get_outbox_entry("mut-create-1").unwrap().unwrap();
    assert_eq!(e1.status, OutboxStatus::Pending);
    assert_eq!(e1.attempt_count, 1);
    assert_eq!(e1.next_retry_at, 1_600);

    let early = push_outbox_once(&client, &storage, &cfg, 1_500)
        .await
        .unwrap();
    assert_eq!(early.mutations_processed, 0);

    let fail_429 = push_outbox_once(&client, &storage, &cfg, 1_600)
        .await
        .unwrap();
    assert_eq!(fail_429.retried_count, 2);
    let e2 = storage.get_outbox_entry("mut-create-1").unwrap().unwrap();
    assert_eq!(e2.attempt_count, 2);
    assert_eq!(e2.next_retry_at, 3_600);

    let ok_report = push_outbox_once(&client, &storage, &cfg, 3_600)
        .await
        .unwrap();
    assert_eq!(ok_report.applied_count, 1);
    assert_eq!(ok_report.conflict_count, 1);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    assert_eq!(
        storage
            .get_outbox_entry("mut-create-1")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Acked
    );
    assert_eq!(
        storage
            .get_outbox_entry("mut-conflict-1")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Failed
    );

    let created_local = storage.get_item("item-new").unwrap().unwrap();
    assert_eq!(created_local.title, "Offline Created");
    assert_eq!(created_local.revision, 1);

    let server_winner = storage.get_item("item-conflict").unwrap().unwrap();
    assert_eq!(server_winner.revision, 2);
    assert_eq!(
        server_winner.content_inline.as_deref(),
        Some("server winning body")
    );

    let conflict_id = ok_report
        .outcomes
        .iter()
        .find_map(|o| match &o.kind {
            PushOutcomeKind::Conflict {
                conflict_item_id, ..
            } => conflict_item_id.clone(),
            _ => None,
        })
        .expect("conflict_item_id must be present");
    let conflict_copy = storage.get_item(&conflict_id).unwrap().unwrap();
    assert!(conflict_copy.title.starts_with("Offline Draft (Conflict "));
    assert_eq!(
        conflict_copy.content_inline.as_deref(),
        Some("offline local edit")
    );

    server.shutdown();
}

#[tokio::test]
async fn outbox_push_isolates_partial_4xx_batch_and_handles_http_409_and_401() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client =
        SyncHttpClient::new(SyncClientConfig::new(&server.base_url).with_bearer_token("bad-token"))
            .unwrap();

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-good-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-good".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "kind": "markdown", "title": "Good", "content_inline": "ok" })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-bad-2".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("missing-item-id".to_owned()),
                op: SyncOp::Delete,
                base_revision: Some(1),
                permanent: None,
                data: None,
                payload: None,
            },
            1_001,
        )
        .unwrap();

    let cfg = OutboxPushConfig::default();
    let unauth = push_outbox_once(&client, &storage, &cfg, 1_100)
        .await
        .unwrap_err();
    assert!(matches!(
        unauth,
        SyncError::Unauthorized { status: 401, .. }
    ));
    assert_eq!(storage.count_outbox_pending().unwrap(), 2);
    assert_eq!(
        storage
            .get_outbox_entry("mut-good-1")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Pending
    );

    client.set_bearer_token(Some("test-token".to_owned()));
    let isolated = push_outbox_all(&client, &storage, &cfg).await.unwrap();
    assert_eq!(isolated.applied_count, 1);
    assert_eq!(isolated.failed_count, 1);
    assert_eq!(
        storage
            .get_outbox_entry("mut-good-1")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Acked
    );
    assert_eq!(
        storage
            .get_outbox_entry("mut-bad-2")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Failed
    );

    {
        let mut s = server.state.lock().unwrap();
        s.force_http_409 = true;
        let mut updated = s.items.get("item-good").unwrap().clone();
        updated.item.revision = 2;
        updated.item.content_inline = Some("server v2".to_owned());
        s.items.insert("item-good".to_owned(), updated);
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-http-409".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-good".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "title": "Good", "content_inline": "client stale edit" })),
                payload: None,
            },
            2_000,
        )
        .unwrap();

    let conflict_409 = push_outbox_once(&client, &storage, &cfg, 2_100)
        .await
        .unwrap();
    assert_eq!(conflict_409.conflict_count, 1);
    assert_eq!(
        storage
            .get_item("item-good")
            .unwrap()
            .unwrap()
            .content_inline
            .as_deref(),
        Some("server v2")
    );

    server.shutdown();
}

#[tokio::test]
async fn r2_presign_upload_commit_dedup_range_chunked_and_blob_cache_flows() {
    let server = MockServer::start("test-token").await;
    let ext_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_addr = ext_listener.local_addr().unwrap();
    let ext_auth_seen = Arc::new(Mutex::new(None::<String>));
    let ext_auth_clone = Arc::clone(&ext_auth_seen);
    let server_state = Arc::clone(&server.state);

    let ext_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = ext_listener.accept().await {
            let ext_auth = Arc::clone(&ext_auth_clone);
            let server_state = Arc::clone(&server_state);
            tokio::spawn(async move {
                let Some((raw, head_end)) = read_http_head(&mut stream).await else {
                    return;
                };
                let Some((_method, path, _query, headers)) = parse_headers(&raw[..head_end]) else {
                    return;
                };
                let len = headers
                    .get("content-length")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut body = raw[head_end..].to_vec();
                while body.len() < len {
                    let mut extra = vec![0u8; len - body.len()];
                    let Ok(n) = stream.read(&mut extra).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    body.extend_from_slice(&extra[..n]);
                }
                body.truncate(len);
                *ext_auth.lock().unwrap() = headers.get("authorization").cloned();
                let sha = path.rsplit('/').next().unwrap().to_owned();
                let mime = headers
                    .get("content-type")
                    .cloned()
                    .unwrap_or_else(|| "application/octet-stream".to_owned());
                server_state
                    .lock()
                    .unwrap()
                    .staged_r2
                    .insert(sha, (body, mime));
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = tempdir().unwrap();
    let storage = Storage::open(dir.path().join("meta.db")).unwrap();
    let cache = BlobCache::new(dir.path().join("blobs"), 4096).unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ".to_vec();
    let sha = sha256_hex(&payload);

    let first = client
        .upload_blob(&payload, "application/octet-stream", false, None)
        .await
        .unwrap();
    assert!(first.uploaded);
    assert!(!first.deduplicated);
    assert_eq!(first.blob.sha256, sha);
    assert_eq!(first.blob.byte_size, payload.len() as u64);

    let second = client
        .upload_blob(&payload, "application/octet-stream", false, None)
        .await
        .unwrap();
    assert!(!second.uploaded);
    assert!(second.deduplicated);
    assert_eq!(second.blob.sha256, sha);

    let ext_payload = b"external-presigned-r2-object-payload".to_vec();
    let ext_sha = sha256_hex(&ext_payload);
    {
        let mut s = server.state.lock().unwrap();
        s.external_upload_url = Some(format!(
            "http://127.0.0.1:{}/r2-put/{ext_sha}?X-Amz-Signature=sig",
            ext_addr.port()
        ));
    }
    let ext_res = client
        .upload_blob(&ext_payload, "text/plain", false, None)
        .await
        .unwrap();
    assert!(ext_res.uploaded);
    assert!(ext_auth_seen.lock().unwrap().is_none());

    let range1 = client
        .download_blob_range(&sha, ByteRange::Inclusive { start: 2, end: 6 })
        .await
        .unwrap();
    assert_eq!(range1.status, 206);
    assert_eq!(range1.bytes, b"23456");
    assert_eq!(range1.total_size, Some(payload.len() as u64));

    let range2 = client
        .download_blob_range(&sha, ByteRange::From { start: 30 })
        .await
        .unwrap();
    assert_eq!(range2.bytes, b"UVWXYZ");

    let range3 = client
        .download_blob_range(&sha, ByteRange::Suffix { length: 4 })
        .await
        .unwrap();
    assert_eq!(range3.bytes, b"WXYZ");

    let oob_err = client
        .download_blob_range(
            &sha,
            ByteRange::Inclusive {
                start: 999,
                end: 1005,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(oob_err, SyncError::HttpStatus { status: 416, .. }));

    let chunked = client.download_blob_chunked(&sha, 7).await.unwrap();
    assert_eq!(chunked.bytes, payload);

    let cached_first = client
        .download_blob_cached(&storage, &cache, &sha, true, 1_000)
        .await
        .unwrap();
    assert_eq!(cached_first, payload);
    let req_count_after_first = server.state.lock().unwrap().requests.len();

    let cached_second = client
        .download_blob_cached(&storage, &cache, &sha, true, 2_000)
        .await
        .unwrap();
    assert_eq!(cached_second, payload);
    assert_eq!(
        server.state.lock().unwrap().requests.len(),
        req_count_after_first
    );

    let bad_sha = "f".repeat(64);
    {
        let mut s = server.state.lock().unwrap();
        s.blobs.insert(
            bad_sha.clone(),
            (
                b"corrupted bytes".to_vec(),
                "application/octet-stream".to_owned(),
            ),
        );
    }
    let mismatch = client.download_blob(&bad_sha).await.unwrap_err();
    assert!(matches!(mismatch, SyncError::Sha256Mismatch { .. }));

    ext_task.abort();
    server.shutdown();
}

#[tokio::test]
async fn ws_listener_handles_events_triggers_delta_on_gaps_and_catches_up_on_reconnect() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        let seq1 = s.next_seq();
        s.items.insert(
            "item-init".to_owned(),
            make_item("item-init", None, "Init", "before ws", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq1,
            entity_type: SyncEntityType::Item,
            entity_id: "item-init".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_000,
        });
    }

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig::default(),
                ws: WsListenerConfig {
                    ping_interval: Some(Duration::from_millis(40)),
                    pong_timeout: Some(Duration::from_millis(500)),
                    reconnect_base_delay_ms: 25,
                    reconnect_max_delay_ms: 100,
                    sync_on_connect: true,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let mut rx = engine.subscribe();
    let handle = engine.start_background();

    let wait_until = |target_seq: u64| {
        let storage = Arc::clone(&storage);
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            loop {
                if storage.last_synced_seq().unwrap() >= target_seq {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "timed out waiting for seq {target_seq}, current={}",
                    storage.last_synced_seq().unwrap()
                );
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    };

    wait_until(1).await;
    assert_eq!(
        storage.get_item("item-init").unwrap().unwrap().title,
        "Init"
    );

    let seq2;
    {
        let mut s = server.state.lock().unwrap();
        seq2 = s.next_seq();
        s.items.insert(
            "item-live".to_owned(),
            make_item("item-live", None, "Live", "ws pushed", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq2,
            entity_type: SyncEntityType::Item,
            entity_id: "item-live".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_000,
        });
    }
    server.broadcast_event(&SyncWsEvent {
        seq: seq2,
        entity_type: SyncEntityType::Item,
        entity_id: "item-live".to_owned(),
        op: SyncOp::Upsert,
    });
    wait_until(2).await;
    assert_eq!(
        storage.get_item("item-live").unwrap().unwrap().title,
        "Live"
    );

    let seq4;
    {
        let mut s = server.state.lock().unwrap();
        let seq3 = s.next_seq();
        s.items.insert(
            "item-gap-3".to_owned(),
            make_item("item-gap-3", None, "Gap 3", "missed event", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq3,
            entity_type: SyncEntityType::Item,
            entity_id: "item-gap-3".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 3_000,
        });

        seq4 = s.next_seq();
        s.items.insert(
            "item-gap-4".to_owned(),
            make_item("item-gap-4", None, "Gap 4", "after gap", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq4,
            entity_type: SyncEntityType::Item,
            entity_id: "item-gap-4".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 4_000,
        });
    }
    server.broadcast_event(&SyncWsEvent {
        seq: seq4,
        entity_type: SyncEntityType::Item,
        entity_id: "item-gap-4".to_owned(),
        op: SyncOp::Upsert,
    });
    wait_until(4).await;
    assert_eq!(
        storage.get_item("item-gap-3").unwrap().unwrap().title,
        "Gap 3"
    );
    assert_eq!(
        storage.get_item("item-gap-4").unwrap().unwrap().title,
        "Gap 4"
    );

    server.drop_ws_connections();
    {
        let mut s = server.state.lock().unwrap();
        let seq5 = s.next_seq();
        s.items.insert(
            "item-reconn".to_owned(),
            make_item(
                "item-reconn",
                None,
                "Reconnected",
                "missed while down",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq5,
            entity_type: SyncEntityType::Item,
            entity_id: "item-reconn".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 5_000,
        });
    }
    wait_until(5).await;
    assert_eq!(
        storage.get_item("item-reconn").unwrap().unwrap().title,
        "Reconnected"
    );

    let mut saw_gap = false;
    let mut saw_reconnect = false;
    while let Ok(note) = rx.try_recv() {
        match note {
            SyncNotification::GapDetected {
                expected_min_seq: 3,
                received_seq: 4,
            } => saw_gap = true,
            SyncNotification::Connected { reconnect_attempt } if reconnect_attempt >= 1 => {
                saw_reconnect = true
            }
            _ => {}
        }
    }
    assert!(saw_gap);
    assert!(saw_reconnect);

    let conn_count = AtomicUsize::new(server.state.lock().unwrap().ws_connections);
    assert!(conn_count.load(Ordering::Relaxed) >= 2);

    handle.shutdown().await;
    server.shutdown();
    let _ = Bytes::new();
}

#[tokio::test]
async fn delta_apply_rejects_invalid_item_before_mutating_storage_or_seq() {
    let storage = Storage::open_in_memory().unwrap();
    storage.set_last_synced_seq(5, 100).unwrap();

    let valid_item = make_item("item-ok", None, "Valid", "ok", 1, None);
    let mut oversized_item = make_item("item-bad", None, "TooBig", "x", 1, None);
    oversized_item.item.content_inline = Some("a".repeat(MAX_INLINE_CONTENT_BYTES + 1));

    let delta = SyncDeltaResponse {
        since_seq: 5,
        latest_seq: 7,
        has_more: false,
        entries: vec![
            SyncLogEntry {
                seq: 6,
                entity_type: SyncEntityType::Item,
                entity_id: "item-ok".to_owned(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 200,
            },
            SyncLogEntry {
                seq: 7,
                entity_type: SyncEntityType::Item,
                entity_id: "item-bad".to_owned(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 201,
            },
        ],
        entities: SyncDeltaEntities {
            items: vec![valid_item, oversized_item],
            folders: Vec::new(),
            tags: Vec::new(),
            config: Vec::new(),
        },
    };

    let err = apply_delta_page(&storage, &delta, 300).unwrap_err();
    assert!(matches!(
        err,
        SyncError::Model(ModelError::InlineContentTooLarge { .. })
    ));
    assert_eq!(storage.last_synced_seq().unwrap(), 5);
    assert!(storage.get_item("item-ok").unwrap().is_none());
}

#[tokio::test]
async fn outbox_e2ee_vault_conflict_and_delete_and_config_conflict_reconcile_without_data_loss() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let mut vault_server = make_item(
        "item-vault",
        None,
        ENCRYPTED_TITLE_PLACEHOLDER,
        "cipher-server-v2",
        2,
        None,
    );
    vault_server.item.encryption_mode = EncryptionMode::E2eeV1;
    vault_server.item.encryption_meta = Some(json!({ "nonce": "n2", "key_id": "k1" }));
    vault_server.item.ai_index_status = AiIndexStatus::Disabled;

    let mut vault_conflict_copy = make_item(
        "item-vault-conflict",
        None,
        ENCRYPTED_TITLE_PLACEHOLDER,
        "cipher-client-offline",
        1,
        None,
    );
    vault_conflict_copy.item.encryption_mode = EncryptionMode::E2eeV1;
    vault_conflict_copy.item.encryption_meta =
        Some(json!({ "nonce": "n1", "key_id": "k1", "source_item_id": "item-vault" }));
    vault_conflict_copy.item.ai_index_status = AiIndexStatus::Disabled;

    {
        let mut s = server.state.lock().unwrap();
        s.items
            .insert("item-vault".to_owned(), vault_server.clone());
        s.items.insert(
            "item-del-target".to_owned(),
            make_item(
                "item-del-target",
                None,
                "Updated On Server",
                "keep me",
                3,
                None,
            ),
        );
        s.configs.insert(
            "keymap.mode".to_owned(),
            ConfigEntry {
                key: "keymap.mode".to_owned(),
                value: json!("emacs"),
                revision: 2,
                updated_at: 2_000,
            },
        );
        let push_resp = SyncPushResponse {
            results: vec![
                json!({
                    "client_mutation_id": "mut-vault-c",
                    "status": "conflict",
                    "replayed": false,
                    "entity_type": "item",
                    "entity_id": "item-vault",
                    "op": "upsert",
                    "seq": 10,
                    "base_revision": 1,
                    "current_revision": 2,
                    "conflict_item_id": "item-vault-conflict",
                    "conflict_item": vault_conflict_copy,
                    "current_item": vault_server
                }),
                json!({
                    "client_mutation_id": "mut-del-c",
                    "status": "conflict",
                    "replayed": false,
                    "entity_type": "item",
                    "entity_id": "item-del-target",
                    "op": "delete",
                    "seq": Value::Null,
                    "base_revision": 1,
                    "current_revision": 3,
                    "current_item": s.items.get("item-del-target").unwrap()
                }),
                json!({
                    "client_mutation_id": "mut-cfg-c",
                    "status": "conflict",
                    "replayed": false,
                    "entity_type": "config",
                    "entity_id": "keymap.mode",
                    "op": "upsert",
                    "seq": Value::Null,
                    "base_revision": 1,
                    "current_revision": 2,
                    "current_entry": s.configs.get("keymap.mode").unwrap()
                }),
            ],
            conflicts: vec![],
            latest_seq: 10,
        };
        s.applied_mutations.clear();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            200,
            &serde_json::to_value(push_resp).unwrap(),
        ));
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-vault-c".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-vault".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "content_inline": "cipher-client-offline" })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-del-c".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-del-target".to_owned()),
                op: SyncOp::Delete,
                base_revision: Some(1),
                permanent: None,
                data: None,
                payload: None,
            },
            1_001,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-cfg-c".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("keymap.mode".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "value": "vim" })),
                payload: None,
            },
            1_002,
        )
        .unwrap();

    let report = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 2_000)
        .await
        .unwrap();
    assert_eq!(report.conflict_count, 3);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    let local_vault = storage.get_item("item-vault").unwrap().unwrap();
    assert_eq!(local_vault.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(local_vault.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert_eq!(
        local_vault.content_inline.as_deref(),
        Some("cipher-server-v2")
    );
    assert_eq!(storage.raw_fts_count_for_item("item-vault").unwrap(), 0);

    let local_vault_copy = storage.get_item("item-vault-conflict").unwrap().unwrap();
    assert_eq!(local_vault_copy.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(
        local_vault_copy.content_inline.as_deref(),
        Some("cipher-client-offline")
    );
    assert_eq!(
        storage
            .raw_fts_count_for_item("item-vault-conflict")
            .unwrap(),
        0
    );

    let del_target = storage.get_item("item-del-target").unwrap().unwrap();
    assert_eq!(del_target.revision, 3);
    assert_eq!(del_target.content_inline.as_deref(), Some("keep me"));
    assert_eq!(
        storage
            .search_fts(&LocalSearchQuery::new("keep"))
            .unwrap()
            .total,
        1
    );

    let cfg = storage.get_config("keymap.mode").unwrap().unwrap();
    assert_eq!(cfg.value, json!("emacs"));
    assert_eq!(cfg.revision, 2);

    server.shutdown();
}

#[tokio::test]
async fn outbox_max_attempts_caps_retries_and_engine_notify_outbox_and_pong_catch_up() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures
            .push_back(MockHttpResponse::json(500, &json!({ "error": "fail 1" })));
        s.queued_push_failures
            .push_back(MockHttpResponse::json(500, &json!({ "error": "fail 2" })));
    }
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-max-try".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("k.fail".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "value": 1 })),
                payload: None,
            },
            100,
        )
        .unwrap();

    let capped_cfg = OutboxPushConfig {
        batch_size: 10,
        base_backoff_ms: 10,
        max_backoff_ms: 100,
        max_attempts: Some(2),
        prune_acked: false,
    };
    let r1 = push_outbox_once(&client, &storage, &capped_cfg, 200)
        .await
        .unwrap();
    assert_eq!(r1.retried_count, 1);
    let r2 = push_outbox_once(&client, &storage, &capped_cfg, 250)
        .await
        .unwrap();
    assert_eq!(r2.failed_count, 1);
    assert_eq!(
        storage
            .get_outbox_entry("mut-max-try")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Failed
    );

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig {
                    page_limit: 50,
                    folder_id: Some("fld-scope".to_owned()),
                },
                outbox: OutboxPushConfig::default(),
                ws: WsListenerConfig {
                    ping_interval: Some(Duration::from_millis(30)),
                    pong_timeout: Some(Duration::from_millis(500)),
                    reconnect_base_delay_ms: 20,
                    reconnect_max_delay_ms: 50,
                    sync_on_connect: true,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    {
        let mut s = server.state.lock().unwrap();
        let seq1 = s.next_seq();
        s.folders.insert(
            "fld-scope".to_owned(),
            Folder {
                id: "fld-scope".to_owned(),
                parent_id: Some("unscoped-missing-parent".to_owned()),
                name: "Scoped".to_owned(),
                icon: None,
                sort_order: 0,
                is_vault: false,
                ai_index_policy: AiIndexPolicy::Inherit,
                created_at: 1_000,
                updated_at: 1_000,
                deleted_at: None,
            },
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq1,
            entity_type: SyncEntityType::Folder,
            entity_id: "fld-scope".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_000,
        });
    }

    let mut rx = engine.subscribe();
    let handle = engine.start_background();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while storage.last_synced_seq().unwrap() < 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        storage
            .get_folder("fld-scope")
            .unwrap()
            .unwrap()
            .parent_id
            .is_none()
    );

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-bg-push".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-bg".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "folder_id": "fld-scope",
                    "kind": "plaintext",
                    "title": "BG",
                    "content_inline": "pushed via notify"
                })),
                payload: None,
            },
            1_500,
        )
        .unwrap();
    handle.notify_outbox();

    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    while storage.count_outbox_pending().unwrap() > 0 || storage.last_synced_seq().unwrap() < 2 {
        assert!(tokio::time::Instant::now() < deadline2);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(storage.get_item("item-bg").unwrap().unwrap().title, "BG");

    {
        let mut s = server.state.lock().unwrap();
        let seq3 = s.next_seq();
        s.items.insert(
            "item-pong-catchup".to_owned(),
            make_item(
                "item-pong-catchup",
                Some("fld-scope"),
                "Pong Catchup",
                "discovered via pong",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq3,
            entity_type: SyncEntityType::Item,
            entity_id: "item-pong-catchup".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_000,
        });
    }

    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(3);
    while storage.last_synced_seq().unwrap() < 3 {
        assert!(tokio::time::Instant::now() < deadline3);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        storage
            .get_item("item-pong-catchup")
            .unwrap()
            .unwrap()
            .title,
        "Pong Catchup"
    );

    let mut saw_pong_behind = false;
    while let Ok(note) = rx.try_recv() {
        if matches!(note, SyncNotification::PongSeqBehind { .. }) {
            saw_pong_behind = true;
        }
    }
    assert!(saw_pong_behind);
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.path == "/v1/sync/delta" && r.query.contains("folder_id=fld-scope"))
    );

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn http_client_url_range_ws_message_and_empty_blob_edge_cases() {
    let https_client =
        SyncHttpClient::new(SyncClientConfig::new("https://sync.example.com")).unwrap();
    assert_eq!(
        https_client.ws_url().unwrap().as_str(),
        "wss://sync.example.com/v1/sync/ws"
    );

    assert_eq!(
        ByteRange::Inclusive { start: 0, end: 9 }
            .to_header_value()
            .unwrap(),
        "bytes=0-9"
    );
    assert!(
        ByteRange::Inclusive { start: 5, end: 2 }
            .to_header_value()
            .is_err()
    );
    assert!(ByteRange::Suffix { length: 0 }.to_header_value().is_err());

    let parsed_cr = ContentRange::parse("bytes 2-6/16").unwrap();
    assert_eq!(parsed_cr.start, 2);
    assert_eq!(parsed_cr.end, 6);
    assert_eq!(parsed_cr.total_size, Some(16));
    assert_eq!(ContentRange::parse("bytes 0-3/*").unwrap().total_size, None);

    assert!(matches!(
        SyncWsMessage::parse_text("{\"type\":\"pong\",\"last_seq\":9}").unwrap(),
        SyncWsMessage::Pong(p) if p.last_seq == 9
    ));
    assert!(matches!(
        SyncWsMessage::parse_text(
            "{\"seq\":4,\"entity_type\":\"item\",\"entity_id\":\"i1\",\"op\":\"upsert\"}"
        )
        .unwrap(),
        SyncWsMessage::Event(ev) if ev.seq == 4 && ev.entity_id == "i1"
    ));

    let server = MockServer::start("test-token").await;
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let empty_sha = sha256_hex(b"");
    let uploaded = client
        .upload_blob(b"", "application/octet-stream", false, None)
        .await
        .unwrap();
    assert_eq!(uploaded.blob.sha256, empty_sha);
    assert_eq!(uploaded.blob.byte_size, 0);

    let chunked_empty = client.download_blob_chunked(&empty_sha, 64).await.unwrap();
    assert!(chunked_empty.bytes.is_empty());

    server.shutdown();
}

#[tokio::test]
async fn background_engine_retries_transient_push_failures_after_backoff_without_poll_or_new_notify()
 {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            500,
            &json!({ "error": "temporary internal error" }),
        ));
        s.queued_push_failures.push_back(MockHttpResponse {
            status: 429,
            headers: vec![
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("Retry-After".to_owned(), "1".to_owned()),
            ],
            body: serde_json::to_vec(&json!({ "error": "rate limited" })).unwrap(),
        });
    }

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig {
                    batch_size: 10,
                    base_backoff_ms: 80,
                    max_backoff_ms: 500,
                    max_attempts: None,
                    prune_acked: false,
                },
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 50,
                    reconnect_max_delay_ms: 200,
                    sync_on_connect: true,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let mut rx = engine.subscribe();
    let handle = engine.start_background();

    let connect_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        match tokio::time::timeout_at(connect_deadline, rx.recv()).await {
            Ok(Ok(SyncNotification::Connected { .. })) => break,
            Ok(Ok(_)) => continue,
            other => panic!("timed out waiting for Connected notification: {other:?}"),
        }
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-auto-retry".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-auto-retry".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "kind": "markdown",
                    "title": "Auto Retry Note",
                    "content_inline": "delivered after backoff"
                })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    handle.notify_outbox();

    let retry_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while storage.count_outbox_pending().unwrap() > 0 || storage.last_synced_seq().unwrap() < 1 {
        assert!(
            tokio::time::Instant::now() < retry_deadline,
            "timed out waiting for automatic retry push; entry={:?}, seq={}",
            storage.get_outbox_entry("mut-auto-retry").unwrap(),
            storage.last_synced_seq().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let entry = storage.get_outbox_entry("mut-auto-retry").unwrap().unwrap();
    assert_eq!(entry.status, OutboxStatus::Acked);
    assert_eq!(entry.attempt_count, 2);
    assert_eq!(
        storage.get_item("item-auto-retry").unwrap().unwrap().title,
        "Auto Retry Note"
    );

    let mut push_reports = Vec::new();
    while let Ok(note) = rx.try_recv() {
        if let SyncNotification::OutboxPushed(report) = note {
            push_reports.push(report);
        }
    }
    assert_eq!(push_reports.len(), 3);
    assert_eq!(push_reports[0].retried_count, 1);
    assert_eq!(push_reports[1].retried_count, 1);
    assert_eq!(push_reports[2].applied_count, 1);

    {
        let s = server.state.lock().unwrap();
        assert_eq!(s.ws_connections, 1);
        let push_reqs = s
            .requests
            .iter()
            .filter(|r| r.path == "/v1/sync/push")
            .count();
        assert_eq!(push_reqs, 3);
    }

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn background_engine_backs_off_on_unauthorized_and_picks_up_existing_outbox_without_sync_on_connect()
 {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-preexisting".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("sync.pref".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "value": true })),
                payload: None,
            },
            100,
        )
        .unwrap();

    let engine = Arc::new(
        SyncEngine::new(
            client.clone(),
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig {
                    batch_size: 10,
                    base_backoff_ms: 80,
                    max_backoff_ms: 300,
                    max_attempts: None,
                    prune_acked: false,
                },
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 50,
                    reconnect_max_delay_ms: 200,
                    sync_on_connect: false,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let handle = engine.start_background();

    let pre_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.count_outbox_pending().unwrap() > 0 {
        assert!(tokio::time::Instant::now() < pre_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        storage.get_config("sync.pref").unwrap().unwrap().value,
        json!(true)
    );

    client.set_bearer_token(Some("invalid-token".to_owned()));
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-401".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("sync.after401".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "value": "ok" })),
                payload: None,
            },
            200,
        )
        .unwrap();
    handle.notify_outbox();

    tokio::time::sleep(Duration::from_millis(260)).await;
    let push_count_while_unauth = server
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.path == "/v1/sync/push")
        .count();
    assert!(
        push_count_while_unauth <= 5,
        "expected backoff without busy-spin, saw {push_count_while_unauth} push requests"
    );

    client.set_bearer_token(Some("test-token".to_owned()));
    let recover_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.count_outbox_pending().unwrap() > 0 {
        assert!(tokio::time::Instant::now() < recover_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        storage.get_config("sync.after401").unwrap().unwrap().value,
        json!("ok")
    );

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn linkless_delta_and_push_reconciliation_preserve_local_outgoing_links_and_backlinks() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    storage
        .create_item(
            ItemCreate {
                id: Some("item-a".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Item A".to_owned()),
                content_inline: Some("links [[item-b]] and ![[item-c]]".to_owned()),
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
            "local",
            1_000,
        )
        .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-b".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Item B".to_owned()),
                content_inline: Some("target b".to_owned()),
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
            "local",
            1_001,
        )
        .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-c".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Item C".to_owned()),
                content_inline: Some("target c".to_owned()),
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
            "local",
            1_002,
        )
        .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("item-d".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Item D".to_owned()),
                content_inline: Some("links [[item-b]]".to_owned()),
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
            "local",
            1_003,
        )
        .unwrap();

    storage
        .set_item_links(
            "item-a",
            &[
                ItemLink {
                    source_item_id: "item-a".to_owned(),
                    target_item_id: "item-b".to_owned(),
                    link_type: LinkType::Reference,
                    context_snippet: Some("links [[item-b]]".to_owned()),
                },
                ItemLink {
                    source_item_id: "item-a".to_owned(),
                    target_item_id: "item-c".to_owned(),
                    link_type: LinkType::Embed,
                    context_snippet: Some("![[item-c]]".to_owned()),
                },
            ],
        )
        .unwrap();
    storage
        .set_item_links(
            "item-d",
            &[ItemLink {
                source_item_id: "item-d".to_owned(),
                target_item_id: "item-b".to_owned(),
                link_type: LinkType::Reference,
                context_snippet: Some("links [[item-b]]".to_owned()),
            }],
        )
        .unwrap();

    let delta_json = json!({
        "since_seq": 0,
        "latest_seq": 1,
        "has_more": false,
        "entries": [{
            "seq": 1,
            "entity_type": "item",
            "entity_id": "item-a",
            "op": "upsert",
            "payload": null,
            "created_at": 2_000
        }],
        "entities": {
            "items": [{
                "id": "item-a",
                "folder_id": null,
                "kind": "markdown",
                "mime_type": "text/markdown",
                "title": "Item A v2",
                "content_inline": "links [[item-b]] and ![[item-c]]",
                "blob_sha256": null,
                "blob_url": null,
                "byte_size": 32,
                "metadata": {},
                "extracted_text": null,
                "encryption_mode": "none",
                "encryption_meta": null,
                "ai_index_status": "pending",
                "revision": 2,
                "pinned": false,
                "created_at": 1_000,
                "updated_at": 2_000,
                "deleted_at": null,
                "tags": []
            }],
            "folders": [],
            "tags": [],
            "config": []
        }
    });
    let delta: SyncDeltaResponse = serde_json::from_value(delta_json).unwrap();
    apply_delta_page(&storage, &delta, 2_000).unwrap();

    assert_eq!(
        storage.get_item("item-a").unwrap().unwrap().title,
        "Item A v2"
    );
    assert_eq!(storage.get_outgoing_links("item-a").unwrap().len(), 2);
    assert_eq!(storage.get_backlinks("item-b").unwrap().len(), 2);
    assert_eq!(storage.get_backlinks("item-c").unwrap().len(), 1);

    {
        let mut s = server.state.lock().unwrap();
        s.items.insert(
            "item-a".to_owned(),
            make_item(
                "item-a",
                None,
                "Item A v2",
                "links [[item-b]] and ![[item-c]]",
                2,
                None,
            ),
        );
        s.items.insert(
            "item-d".to_owned(),
            make_item("item-d", None, "Item D", "links [[item-b]]", 1, None),
        );
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-a-applied".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-a".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(2),
                permanent: None,
                data: Some(json!({ "title": "Item A v3" })),
                payload: None,
            },
            2_100,
        )
        .unwrap();
    let applied_rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 2_200)
        .await
        .unwrap();
    assert_eq!(applied_rep.applied_count, 1);
    assert_eq!(storage.get_item("item-a").unwrap().unwrap().revision, 3);
    assert_eq!(storage.get_outgoing_links("item-a").unwrap().len(), 2);
    assert_eq!(storage.get_backlinks("item-c").unwrap().len(), 1);

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-a-conflict".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-a".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "title": "Item A stale" })),
                payload: None,
            },
            2_300,
        )
        .unwrap();
    let conflict_rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 2_400)
        .await
        .unwrap();
    assert_eq!(conflict_rep.conflict_count, 1);
    assert_eq!(storage.get_item("item-a").unwrap().unwrap().revision, 3);
    assert_eq!(storage.get_outgoing_links("item-a").unwrap().len(), 2);
    assert_eq!(storage.get_backlinks("item-b").unwrap().len(), 2);

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-d-soft-del".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-d".to_owned()),
                op: SyncOp::Delete,
                base_revision: Some(1),
                permanent: Some(false),
                data: None,
                payload: None,
            },
            2_500,
        )
        .unwrap();
    let del_rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 2_600)
        .await
        .unwrap();
    assert_eq!(del_rep.applied_count, 1);
    assert!(
        storage
            .get_item("item-d")
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );

    let restore_d = SyncDeltaResponse {
        since_seq: 1,
        latest_seq: 2,
        has_more: false,
        entries: vec![SyncLogEntry {
            seq: 2,
            entity_type: SyncEntityType::Item,
            entity_id: "item-d".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_700,
        }],
        entities: SyncDeltaEntities {
            items: vec![make_item(
                "item-d",
                None,
                "Item D",
                "links [[item-b]]",
                3,
                None,
            )],
            folders: Vec::new(),
            tags: Vec::new(),
            config: Vec::new(),
        },
    };
    apply_delta_page(&storage, &restore_d, 2_700).unwrap();
    assert_eq!(storage.get_outgoing_links("item-d").unwrap().len(), 1);

    let mut populated_a = make_item("item-a", None, "Item A v4", "only [[item-c]]", 4, None);
    populated_a.outgoing_links = vec![
        ItemLinkNeighbor {
            source_item_id: "item-a".to_owned(),
            target_item_id: "item-c".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: Some("only [[item-c]]".to_owned()),
            item: LinkedItemSummary {
                id: "item-c".to_owned(),
                title: "Item C".to_owned(),
                kind: ItemKind::Markdown,
                folder_id: None,
                updated_at: 1_002,
            },
        },
        ItemLinkNeighbor {
            source_item_id: "item-a".to_owned(),
            target_item_id: "item-nonexistent".to_owned(),
            link_type: LinkType::Reference,
            context_snippet: None,
            item: LinkedItemSummary {
                id: "item-nonexistent".to_owned(),
                title: "Missing".to_owned(),
                kind: ItemKind::Markdown,
                folder_id: None,
                updated_at: 1_002,
            },
        },
    ];
    let populated_delta = SyncDeltaResponse {
        since_seq: 2,
        latest_seq: 3,
        has_more: false,
        entries: vec![SyncLogEntry {
            seq: 3,
            entity_type: SyncEntityType::Item,
            entity_id: "item-a".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_800,
        }],
        entities: SyncDeltaEntities {
            items: vec![populated_a.clone()],
            folders: Vec::new(),
            tags: Vec::new(),
            config: Vec::new(),
        },
    };
    apply_delta_page(&storage, &populated_delta, 2_800).unwrap();

    let links_after_populated = storage.get_outgoing_links("item-a").unwrap();
    assert_eq!(links_after_populated.len(), 1);
    assert_eq!(links_after_populated[0].target_item_id, "item-c");
    assert_eq!(storage.get_backlinks("item-b").unwrap().len(), 1);

    let mut push_populated_a = populated_a;
    push_populated_a.item.revision = 5;
    push_populated_a.outgoing_links = vec![ItemLinkNeighbor {
        source_item_id: "item-a".to_owned(),
        target_item_id: "item-b".to_owned(),
        link_type: LinkType::Reference,
        context_snippet: Some("now [[item-b]]".to_owned()),
        item: LinkedItemSummary {
            id: "item-b".to_owned(),
            title: "Item B".to_owned(),
            kind: ItemKind::Markdown,
            folder_id: None,
            updated_at: 1_001,
        },
    }];
    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            200,
            &json!({
                "results": [{
                    "client_mutation_id": "mut-a-pop-push",
                    "status": "applied",
                    "replayed": false,
                    "entity_type": "item",
                    "entity_id": "item-a",
                    "op": "upsert",
                    "seq": 4,
                    "revision": 5,
                    "item": push_populated_a
                }],
                "conflicts": [],
                "latest_seq": 4
            }),
        ));
    }
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-a-pop-push".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-a".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(4),
                permanent: None,
                data: Some(json!({ "content_inline": "now [[item-b]]" })),
                payload: None,
            },
            2_900,
        )
        .unwrap();
    let pop_push_rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 3_000)
        .await
        .unwrap();
    assert_eq!(pop_push_rep.applied_count, 1);
    let links_after_push = storage.get_outgoing_links("item-a").unwrap();
    assert_eq!(links_after_push.len(), 1);
    assert_eq!(links_after_push[0].target_item_id, "item-b");
    assert!(storage.get_backlinks("item-c").unwrap().is_empty());

    server.shutdown();
}

#[tokio::test]
async fn outbox_preserves_fifo_order_across_retry_backoff_and_409_fallback() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            500,
            &json!({ "error": "transient folder creation failure" }),
        ));
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-fld-fifo".to_owned(),
                entity_type: SyncEntityType::Folder,
                entity_id: Some("fld-fifo".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "name": "Offline Folder" })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-item-fifo".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-fifo".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "folder_id": "fld-fifo",
                    "kind": "markdown",
                    "title": "Dependent Note",
                    "content_inline": "must wait for folder"
                })),
                payload: None,
            },
            1_001,
        )
        .unwrap();

    let batch_one_cfg = OutboxPushConfig {
        batch_size: 1,
        base_backoff_ms: 500,
        max_backoff_ms: 5_000,
        max_attempts: None,
        prune_acked: false,
    };

    let first_attempt = push_outbox_once(&client, &storage, &batch_one_cfg, 1_100)
        .await
        .unwrap();
    assert_eq!(first_attempt.retried_count, 1);
    assert_eq!(first_attempt.failed_count, 0);

    let folder_entry = storage.get_outbox_entry("mut-fld-fifo").unwrap().unwrap();
    assert_eq!(folder_entry.status, OutboxStatus::Pending);
    assert_eq!(folder_entry.next_retry_at, 1_600);

    let early_attempt = push_outbox_once(&client, &storage, &batch_one_cfg, 1_500)
        .await
        .unwrap();
    assert_eq!(early_attempt.batches_sent, 0);
    assert_eq!(early_attempt.mutations_processed, 0);
    assert_eq!(early_attempt.failed_count, 0);

    let item_before_deadline = storage.get_outbox_entry("mut-item-fifo").unwrap().unwrap();
    assert_eq!(item_before_deadline.status, OutboxStatus::Pending);
    assert_eq!(item_before_deadline.attempt_count, 0);

    {
        let s = server.state.lock().unwrap();
        let push_reqs = s
            .requests
            .iter()
            .filter(|r| r.path == "/v1/sync/push")
            .count();
        assert_eq!(push_reqs, 1);
    }

    let folder_retry_ok = push_outbox_once(&client, &storage, &batch_one_cfg, 1_600)
        .await
        .unwrap();
    assert_eq!(folder_retry_ok.applied_count, 1);
    assert_eq!(folder_retry_ok.failed_count, 0);

    let item_after_folder = push_outbox_once(&client, &storage, &batch_one_cfg, 1_601)
        .await
        .unwrap();
    assert_eq!(item_after_folder.applied_count, 1);
    assert_eq!(item_after_folder.failed_count, 0);

    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    assert_eq!(
        storage.get_folder("fld-fifo").unwrap().unwrap().name,
        "Offline Folder"
    );
    assert_eq!(
        storage
            .get_item("item-fifo")
            .unwrap()
            .unwrap()
            .folder_id
            .as_deref(),
        Some("fld-fifo")
    );

    {
        let s = server.state.lock().unwrap();
        let push_reqs: Vec<&RecordedRequest> = s
            .requests
            .iter()
            .filter(|r| r.path == "/v1/sync/push")
            .collect();
        assert_eq!(push_reqs.len(), 3);
        let req2_body: Value = serde_json::from_slice(&push_reqs[1].body).unwrap();
        let req3_body: Value = serde_json::from_slice(&push_reqs[2].body).unwrap();
        assert_eq!(
            req2_body["mutations"][0]["client_mutation_id"],
            json!("mut-fld-fifo")
        );
        assert_eq!(
            req3_body["mutations"][0]["client_mutation_id"],
            json!("mut-item-fifo")
        );
    }

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            409,
            &json!({ "error": "batch conflict fallback trigger" }),
        ));
        s.queued_push_failures.push_back(MockHttpResponse::json(
            500,
            &json!({ "error": "transient error during per-entry fallback" }),
        ));
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-fld-409".to_owned(),
                entity_type: SyncEntityType::Folder,
                entity_id: Some("fld-409".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "name": "Fallback Folder" })),
                payload: None,
            },
            2_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-item-409".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-409".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "folder_id": "fld-409",
                    "kind": "markdown",
                    "title": "Fallback Child",
                    "content_inline": "must stay pending behind folder"
                })),
                payload: None,
            },
            2_001,
        )
        .unwrap();

    let batch_ten_cfg = OutboxPushConfig {
        batch_size: 10,
        base_backoff_ms: 500,
        max_backoff_ms: 5_000,
        max_attempts: None,
        prune_acked: false,
    };

    let fallback_report = push_outbox_once(&client, &storage, &batch_ten_cfg, 2_100)
        .await
        .unwrap();
    assert_eq!(fallback_report.retried_count, 1);
    assert_eq!(fallback_report.failed_count, 0);

    let fld_409_entry = storage.get_outbox_entry("mut-fld-409").unwrap().unwrap();
    assert_eq!(fld_409_entry.status, OutboxStatus::Pending);
    assert_eq!(fld_409_entry.next_retry_at, 2_600);

    let item_409_entry = storage.get_outbox_entry("mut-item-409").unwrap().unwrap();
    assert_eq!(item_409_entry.status, OutboxStatus::Pending);
    assert_eq!(item_409_entry.attempt_count, 0);

    let early_fallback = push_outbox_once(&client, &storage, &batch_ten_cfg, 2_500)
        .await
        .unwrap();
    assert_eq!(early_fallback.batches_sent, 0);
    assert_eq!(early_fallback.mutations_processed, 0);

    let after_fallback_deadline = push_outbox_once(&client, &storage, &batch_ten_cfg, 2_600)
        .await
        .unwrap();
    assert_eq!(after_fallback_deadline.applied_count, 2);
    assert_eq!(after_fallback_deadline.failed_count, 0);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    server.shutdown();
}

#[tokio::test]
async fn background_engine_defers_dependent_mutation_behind_head_backoff_without_spinning() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            500,
            &json!({ "error": "transient folder error" }),
        ));
    }

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig {
                    batch_size: 1,
                    base_backoff_ms: 250,
                    max_backoff_ms: 1_000,
                    max_attempts: None,
                    prune_acked: false,
                },
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 30,
                    reconnect_max_delay_ms: 100,
                    sync_on_connect: false,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let mut rx = engine.subscribe();
    let handle = engine.start_background();

    let connect_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match tokio::time::timeout_at(connect_deadline, rx.recv()).await {
            Ok(Ok(SyncNotification::Connected { .. })) => break,
            Ok(Ok(_)) => continue,
            other => panic!("timed out waiting for Connected: {other:?}"),
        }
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-engine-fld".to_owned(),
                entity_type: SyncEntityType::Folder,
                entity_id: Some("fld-engine-dep".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "name": "Engine Folder" })),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    handle.notify_outbox();

    let retry_recorded_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage
        .get_outbox_entry("mut-engine-fld")
        .unwrap()
        .unwrap()
        .attempt_count
        < 1
    {
        assert!(tokio::time::Instant::now() < retry_recorded_deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-engine-item".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-engine-dep".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "folder_id": "fld-engine-dep",
                    "kind": "markdown",
                    "title": "Dependent Engine Note",
                    "content_inline": "must wait for head folder backoff"
                })),
                payload: None,
            },
            1_010,
        )
        .unwrap();
    handle.notify_outbox();

    tokio::time::sleep(Duration::from_millis(120)).await;
    {
        let s = server.state.lock().unwrap();
        let push_reqs = s
            .requests
            .iter()
            .filter(|r| r.path == "/v1/sync/push")
            .count();
        assert_eq!(
            push_reqs, 1,
            "dependent item must not push or spin while head folder is in backoff"
        );
    }
    assert_eq!(
        storage
            .get_outbox_entry("mut-engine-item")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Pending
    );

    let finish_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.count_outbox_pending().unwrap() > 0 {
        assert!(
            tokio::time::Instant::now() < finish_deadline,
            "timed out waiting for head + dependent item to complete"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    assert_eq!(
        storage
            .get_outbox_entry("mut-engine-fld")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Acked
    );
    assert_eq!(
        storage
            .get_outbox_entry("mut-engine-item")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Acked
    );
    assert_eq!(
        storage
            .get_item("item-engine-dep")
            .unwrap()
            .unwrap()
            .folder_id
            .as_deref(),
        Some("fld-engine-dep")
    );

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn background_engine_polls_and_pushes_over_http_while_ws_is_disconnected() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.reject_ws_status = Some(503);
        let seq1 = s.next_seq();
        s.items.insert(
            "item-http-poll-1".to_owned(),
            make_item(
                "item-http-poll-1",
                None,
                "HTTP Poll 1",
                "pulled without ws",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq1,
            entity_type: SyncEntityType::Item,
            entity_id: "item-http-poll-1".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_000,
        });
    }

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig {
                    batch_size: 10,
                    base_backoff_ms: 40,
                    max_backoff_ms: 200,
                    max_attempts: None,
                    prune_acked: false,
                },
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 35,
                    reconnect_max_delay_ms: 100,
                    sync_on_connect: true,
                },
                poll_interval: Some(Duration::from_millis(45)),
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let mut rx = engine.subscribe();
    let handle = engine.start_background();

    let poll1_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.last_synced_seq().unwrap() < 1 {
        assert!(
            tokio::time::Instant::now() < poll1_deadline,
            "timed out waiting for HTTP poll while WS rejected"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        storage.get_item("item-http-poll-1").unwrap().unwrap().title,
        "HTTP Poll 1"
    );
    assert_eq!(server.state.lock().unwrap().ws_connections, 0);

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures.push_back(MockHttpResponse::json(
            500,
            &json!({ "error": "transient http push failure while ws down" }),
        ));
    }

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-http-no-ws".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("item-http-pushed".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "kind": "markdown",
                    "title": "HTTP Push Without WS",
                    "content_inline": "pushed over http"
                })),
                payload: None,
            },
            1_500,
        )
        .unwrap();
    handle.notify_outbox();

    let push_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.count_outbox_pending().unwrap() > 0 || storage.last_synced_seq().unwrap() < 2 {
        assert!(
            tokio::time::Instant::now() < push_deadline,
            "timed out waiting for HTTP outbox push/retry while WS rejected"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        storage
            .get_outbox_entry("mut-http-no-ws")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::Acked
    );
    assert_eq!(
        storage.get_item("item-http-pushed").unwrap().unwrap().title,
        "HTTP Push Without WS"
    );
    assert_eq!(server.state.lock().unwrap().ws_connections, 0);

    {
        let mut s = server.state.lock().unwrap();
        let seq3 = s.next_seq();
        s.items.insert(
            "item-http-poll-2".to_owned(),
            make_item(
                "item-http-poll-2",
                None,
                "HTTP Poll 2",
                "second periodic poll without ws",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq3,
            entity_type: SyncEntityType::Item,
            entity_id: "item-http-poll-2".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_000,
        });
    }

    let poll2_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.last_synced_seq().unwrap() < 3 {
        assert!(
            tokio::time::Instant::now() < poll2_deadline,
            "timed out waiting for second HTTP poll while WS rejected"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        storage.get_item("item-http-poll-2").unwrap().unwrap().title,
        "HTTP Poll 2"
    );

    let ws_attempts_before_unblock = server.state.lock().unwrap().ws_attempts;
    assert!(
        ws_attempts_before_unblock >= 2,
        "expected ongoing WS reconnect attempts, saw {ws_attempts_before_unblock}"
    );
    assert_eq!(server.state.lock().unwrap().ws_connections, 0);

    server.state.lock().unwrap().reject_ws_status = None;

    let ws_connect_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match tokio::time::timeout_at(ws_connect_deadline, rx.recv()).await {
            Ok(Ok(SyncNotification::Connected { reconnect_attempt })) => {
                assert_eq!(reconnect_attempt, 0);
                break;
            }
            Ok(Ok(_)) => continue,
            other => panic!("timed out waiting for WS connect after 503 cleared: {other:?}"),
        }
    }
    assert!(server.state.lock().unwrap().ws_connections >= 1);

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn background_engine_handles_notify_pull_while_ws_is_disconnected_without_poll_interval() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.reject_ws_status = Some(503);
        let seq1 = s.next_seq();
        s.items.insert(
            "item-manual-pull".to_owned(),
            make_item(
                "item-manual-pull",
                None,
                "Manual Pull",
                "pulled via notify_pull while ws down",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq1,
            entity_type: SyncEntityType::Item,
            entity_id: "item-manual-pull".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_000,
        });
    }

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig::default(),
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 40,
                    reconnect_max_delay_ms: 120,
                    sync_on_connect: true,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let handle = engine.start_background();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(storage.last_synced_seq().unwrap(), 0);
    assert_eq!(server.state.lock().unwrap().ws_connections, 0);

    handle.notify_pull();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.last_synced_seq().unwrap() < 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        storage.get_item("item-manual-pull").unwrap().unwrap().title,
        "Manual Pull"
    );
    assert_eq!(server.state.lock().unwrap().ws_connections, 0);

    handle.shutdown().await;
    server.shutdown();
}

#[tokio::test]
async fn sync_engine_rekeys_same_folder_conflict_copies_and_skips_cross_folder_aliases() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let bundle = setup_vault_credentials("sync-rekey-pass", KdfParams::interactive()).unwrap();
    let folder_a = Folder {
        id: "folder-a".to_owned(),
        parent_id: None,
        name: "Folder A".to_owned(),
        icon: None,
        sort_order: 0,
        is_vault: true,
        ai_index_policy: AiIndexPolicy::Disabled,
        created_at: 100,
        updated_at: 100,
        deleted_at: None,
    };
    let folder_b = Folder {
        id: "folder-b".to_owned(),
        parent_id: None,
        name: "Folder B".to_owned(),
        icon: None,
        sort_order: 1,
        is_vault: true,
        ai_index_policy: AiIndexPolicy::Disabled,
        created_at: 100,
        updated_at: 100,
        deleted_at: None,
    };

    let orig_a_enc =
        encrypt_inline_item(&bundle.vmk, "vk_1", "orig-a", "Orig A", Some("OrigBodyA")).unwrap();
    let mut orig_a_detail = make_item(
        "orig-a",
        Some("folder-a"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        orig_a_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    orig_a_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    orig_a_detail.item.encryption_meta =
        Some(serde_json::to_value(&orig_a_enc.encryption_meta).unwrap());
    orig_a_detail.item.ai_index_status = AiIndexStatus::Disabled;

    let orig_b_enc =
        encrypt_inline_item(&bundle.vmk, "vk_1", "orig-b", "Orig B", Some("SecretB")).unwrap();
    let mut orig_b_detail = make_item(
        "orig-b",
        Some("folder-b"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        orig_b_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    orig_b_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    orig_b_detail.item.encryption_meta =
        Some(serde_json::to_value(&orig_b_enc.encryption_meta).unwrap());
    orig_b_detail.item.ai_index_status = AiIndexStatus::Disabled;

    let same_conf_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "orig-a",
        "Same Conflict",
        Some("SameConflictBody"),
    )
    .unwrap();
    let mut same_conf_meta = same_conf_enc.encryption_meta.clone();
    same_conf_meta.source_item_id = Some("orig-a".to_owned());
    let mut same_conf_detail = make_item(
        "conf-same",
        Some("folder-a"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        same_conf_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    same_conf_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    same_conf_detail.item.encryption_meta = Some(serde_json::to_value(&same_conf_meta).unwrap());
    same_conf_detail.item.ai_index_status = AiIndexStatus::Disabled;

    let mut spoof_meta = orig_b_enc.encryption_meta.clone();
    spoof_meta.source_item_id = Some("orig-b".to_owned());
    let mut spoof_detail = make_item(
        "spoof-cross",
        Some("folder-a"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        orig_b_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    spoof_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    spoof_detail.item.encryption_meta = Some(serde_json::to_value(&spoof_meta).unwrap());
    spoof_detail.item.ai_index_status = AiIndexStatus::Disabled;

    {
        let mut s = server.state.lock().unwrap();
        s.folders.insert(folder_a.id.clone(), folder_a.clone());
        s.folders.insert(folder_b.id.clone(), folder_b.clone());
        s.items.insert("orig-a".to_owned(), orig_a_detail.clone());
        s.items.insert("orig-b".to_owned(), orig_b_detail.clone());
        s.items
            .insert("conf-same".to_owned(), same_conf_detail.clone());
        s.items
            .insert("spoof-cross".to_owned(), spoof_detail.clone());
        for (entity_type, entity_id) in [
            (SyncEntityType::Folder, "folder-a"),
            (SyncEntityType::Folder, "folder-b"),
            (SyncEntityType::Item, "orig-a"),
            (SyncEntityType::Item, "orig-b"),
            (SyncEntityType::Item, "conf-same"),
            (SyncEntityType::Item, "spoof-cross"),
        ] {
            let seq = s.next_seq();
            s.sync_log.push(SyncLogEntry {
                seq,
                entity_type,
                entity_id: entity_id.to_owned(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 1_000,
            });
        }
    }

    let engine =
        SyncEngine::new(client, Arc::clone(&storage), SyncEngineConfig::default()).unwrap();
    engine.set_vault_master_key(Some(bundle.vmk.clone()));
    engine.pull_now().await.unwrap();

    let rekeyed = storage.get_item("conf-same").unwrap().unwrap();
    assert_eq!(rekeyed.revision, 2);
    let rekeyed_meta: typica_crypto::EncryptionMeta =
        serde_json::from_value(rekeyed.encryption_meta.clone().unwrap()).unwrap();
    assert_eq!(rekeyed_meta.source_item_id, None);
    let plain = decrypt_inline_item(
        &bundle.vmk,
        "conf-same",
        rekeyed.content_inline.as_deref(),
        &rekeyed_meta,
    )
    .unwrap();
    assert_eq!(plain.title, "Same Conflict");
    assert_eq!(plain.content_inline.as_deref(), Some("SameConflictBody"));
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    let conf_revs = storage.list_item_revisions("conf-same").unwrap();
    assert_eq!(conf_revs.len(), 1);
    assert_eq!(conf_revs[0].revision, 2);

    let stale_alias_delta = SyncDeltaResponse {
        since_seq: 0,
        latest_seq: 6,
        has_more: false,
        entries: vec![SyncLogEntry {
            seq: 5,
            entity_type: SyncEntityType::Item,
            entity_id: "conf-same".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_500,
        }],
        entities: SyncDeltaEntities {
            items: vec![same_conf_detail.clone()],
            folders: Vec::new(),
            tags: Vec::new(),
            config: Vec::new(),
        },
    };
    apply_delta_page_with_vmk(&storage, &stale_alias_delta, Some(&bundle.vmk), 1_500).unwrap();
    let after_pending_hydration = storage.get_item("conf-same").unwrap().unwrap();
    assert_eq!(after_pending_hydration.revision, 2);
    assert_eq!(
        after_pending_hydration.content_inline,
        rekeyed.content_inline
    );
    assert_eq!(
        after_pending_hydration
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id")),
        None
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);

    let rekey_push_rep = engine.push_now().await.unwrap();
    assert_eq!(rekey_push_rep.applied_count, 1);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    storage.prune_acked_outbox(None).unwrap();

    apply_delta_page_with_vmk(&storage, &stale_alias_delta, Some(&bundle.vmk), 1_600).unwrap();
    let after_pushed_hydration = storage.get_item("conf-same").unwrap().unwrap();
    assert_eq!(after_pushed_hydration.revision, 2);
    assert_eq!(
        after_pushed_hydration.content_inline,
        rekeyed.content_inline
    );
    assert_eq!(
        after_pushed_hydration
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id")),
        None
    );

    let untouched_spoof = storage.get_item("spoof-cross").unwrap().unwrap();
    let untouched_meta: typica_crypto::EncryptionMeta =
        serde_json::from_value(untouched_spoof.encryption_meta.unwrap()).unwrap();
    assert_eq!(untouched_meta.source_item_id.as_deref(), Some("orig-b"));
    assert!(matches!(
        storage.decrypt_e2ee_inline_item(
            &bundle.vmk,
            &storage.get_item("spoof-cross").unwrap().unwrap(),
            None
        ),
        Err(typica_storage::StorageError::Unauthorized(_))
    ));

    {
        let mut s = server.state.lock().unwrap();
        s.items.remove("orig-a");
        let del_seq = s.next_seq();
        s.sync_log.push(SyncLogEntry {
            seq: del_seq,
            entity_type: SyncEntityType::Item,
            entity_id: "orig-a".to_owned(),
            op: SyncOp::Delete,
            payload: Some(json!({ "permanent": true })),
            created_at: 2_000,
        });
    }
    engine.pull_now().await.unwrap();
    assert!(storage.get_item("orig-a").unwrap().is_none());
    let after_delete = storage.get_item("conf-same").unwrap().unwrap();
    assert_eq!(
        storage
            .decrypt_e2ee_inline_item(&bundle.vmk, &after_delete, None)
            .unwrap()
            .content_inline
            .as_deref(),
        Some("SameConflictBody")
    );

    let fresh_storage = Arc::new(Storage::open_in_memory().unwrap());
    let fresh_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let fresh_engine = SyncEngine::new(
        fresh_client,
        Arc::clone(&fresh_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();
    fresh_engine.set_vault_master_key(Some(bundle.vmk.clone()));
    fresh_engine.pull_now().await.unwrap();
    assert!(fresh_storage.get_item("orig-a").unwrap().is_none());
    let fresh_conf = fresh_storage.get_item("conf-same").unwrap().unwrap();
    assert_eq!(fresh_conf.revision, 2);
    assert_eq!(
        fresh_conf
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id")),
        None
    );
    assert_eq!(fresh_storage.count_outbox_pending().unwrap(), 0);
    let fresh_plain = fresh_storage
        .decrypt_e2ee_inline_item(&bundle.vmk, &fresh_conf, None)
        .unwrap();
    assert_eq!(fresh_plain.title, "Same Conflict");
    assert_eq!(
        fresh_plain.content_inline.as_deref(),
        Some("SameConflictBody")
    );

    let local_edit_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "orig-b",
        "Orig B Offline",
        Some("OfflineBodyB"),
    )
    .unwrap();
    let mut local_edit_meta = local_edit_enc.encryption_meta.clone();
    local_edit_meta.source_item_id = Some("orig-b".to_owned());
    let mut push_conflict = make_item(
        "push-conf-b",
        Some("folder-b"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        local_edit_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    push_conflict.item.encryption_mode = EncryptionMode::E2eeV1;
    push_conflict.item.encryption_meta = Some(serde_json::to_value(&local_edit_meta).unwrap());
    push_conflict.item.ai_index_status = AiIndexStatus::Disabled;

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-rekey-push".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("orig-b".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(json!({ "title": ENCRYPTED_TITLE_PLACEHOLDER })),
                payload: None,
            },
            3_000,
        )
        .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.items
            .insert("push-conf-b".to_owned(), push_conflict.clone());
        let conf_seq = s.next_seq();
        s.sync_log.push(SyncLogEntry {
            seq: conf_seq,
            entity_type: SyncEntityType::Item,
            entity_id: "push-conf-b".to_owned(),
            op: SyncOp::Upsert,
            payload: Some(json!({ "conflict_of": "orig-b" })),
            created_at: 3_000,
        });
        s.queued_push_failures.push_back(MockHttpResponse::json(
            409,
            &json!({
                "results": [{
                    "client_mutation_id": "mut-rekey-push",
                    "status": "conflict",
                    "replayed": false,
                    "entity_type": "item",
                    "entity_id": "orig-b",
                    "op": "upsert",
                    "seq": conf_seq,
                    "base_revision": 1,
                    "current_revision": 2,
                    "conflict_item_id": "push-conf-b",
                    "current_item": orig_b_detail,
                    "conflict_item": push_conflict
                }],
                "conflicts": [],
                "latest_seq": conf_seq
            }),
        ));
    }

    let push_rep = engine.push_now().await.unwrap();
    assert_eq!(push_rep.conflict_count, 1);
    assert_eq!(push_rep.applied_count, 1);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    let push_rekeyed = storage.get_item("push-conf-b").unwrap().unwrap();
    assert_eq!(push_rekeyed.revision, 2);
    let push_rekeyed_meta: typica_crypto::EncryptionMeta =
        serde_json::from_value(push_rekeyed.encryption_meta.unwrap()).unwrap();
    assert_eq!(push_rekeyed_meta.source_item_id, None);
    assert_eq!(
        decrypt_inline_item(
            &bundle.vmk,
            "push-conf-b",
            push_rekeyed.content_inline.as_deref(),
            &push_rekeyed_meta
        )
        .unwrap()
        .content_inline
        .as_deref(),
        Some("OfflineBodyB")
    );

    {
        let mut s = server.state.lock().unwrap();
        s.items.remove("orig-b");
        let del_seq = s.next_seq();
        s.sync_log.push(SyncLogEntry {
            seq: del_seq,
            entity_type: SyncEntityType::Item,
            entity_id: "orig-b".to_owned(),
            op: SyncOp::Delete,
            payload: Some(json!({ "permanent": true })),
            created_at: 4_000,
        });
    }
    let fresh_after_push_storage = Arc::new(Storage::open_in_memory().unwrap());
    let fresh_after_push_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let fresh_after_push_engine = SyncEngine::new(
        fresh_after_push_client,
        Arc::clone(&fresh_after_push_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();
    fresh_after_push_engine.set_vault_master_key(Some(bundle.vmk.clone()));
    fresh_after_push_engine.pull_now().await.unwrap();
    assert!(
        fresh_after_push_storage
            .get_item("orig-b")
            .unwrap()
            .is_none()
    );
    let fresh_push_conf = fresh_after_push_storage
        .get_item("push-conf-b")
        .unwrap()
        .unwrap();
    assert_eq!(
        fresh_after_push_storage
            .decrypt_e2ee_inline_item(&bundle.vmk, &fresh_push_conf, None)
            .unwrap()
            .content_inline
            .as_deref(),
        Some("OfflineBodyB")
    );

    server.shutdown();
}

#[tokio::test]
async fn unlock_rekey_survives_sync_now_initial_pull_and_fresh_client_recovery_after_source_delete()
{
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let bundle = setup_vault_credentials("unlock-sync-pass", KdfParams::interactive()).unwrap();
    let folder = Folder {
        id: "vault-f".to_owned(),
        parent_id: None,
        name: "Vault".to_owned(),
        icon: None,
        sort_order: 0,
        is_vault: true,
        ai_index_policy: AiIndexPolicy::Disabled,
        created_at: 100,
        updated_at: 100,
        deleted_at: None,
    };
    let orig_enc =
        encrypt_inline_item(&bundle.vmk, "vk_1", "orig-v", "Orig V", Some("OrigBodyV")).unwrap();
    let mut orig_detail = make_item(
        "orig-v",
        Some("vault-f"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        orig_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    orig_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    orig_detail.item.encryption_meta =
        Some(serde_json::to_value(&orig_enc.encryption_meta).unwrap());
    orig_detail.item.ai_index_status = AiIndexStatus::Disabled;

    let conf_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "orig-v",
        "Unlock Conflict",
        Some("UnlockConflictBody"),
    )
    .unwrap();
    let mut conf_meta = conf_enc.encryption_meta.clone();
    conf_meta.source_item_id = Some("orig-v".to_owned());
    let mut conf_detail = make_item(
        "conf-v",
        Some("vault-f"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        conf_enc.content_inline.as_deref().unwrap(),
        1,
        None,
    );
    conf_detail.item.encryption_mode = EncryptionMode::E2eeV1;
    conf_detail.item.encryption_meta = Some(serde_json::to_value(&conf_meta).unwrap());
    conf_detail.item.ai_index_status = AiIndexStatus::Disabled;

    {
        let mut s = server.state.lock().unwrap();
        s.folders.insert(folder.id.clone(), folder.clone());
        s.items.insert("orig-v".to_owned(), orig_detail.clone());
        s.items.insert("conf-v".to_owned(), conf_detail.clone());
        for (entity_type, entity_id) in [
            (SyncEntityType::Folder, "vault-f"),
            (SyncEntityType::Item, "orig-v"),
            (SyncEntityType::Item, "conf-v"),
        ] {
            let seq = s.next_seq();
            s.sync_log.push(SyncLogEntry {
                seq,
                entity_type,
                entity_id: entity_id.to_owned(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 1_000,
            });
        }
    }

    let engine =
        SyncEngine::new(client, Arc::clone(&storage), SyncEngineConfig::default()).unwrap();
    engine.pull_now().await.unwrap();
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    assert_eq!(storage.get_item("conf-v").unwrap().unwrap().revision, 1);

    assert_eq!(
        storage
            .rekey_all_verified_conflict_copies(&bundle.vmk)
            .unwrap(),
        1
    );
    assert_eq!(
        storage
            .rekey_all_verified_conflict_copies(&bundle.vmk)
            .unwrap(),
        0
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    let rekeyed = storage.get_item("conf-v").unwrap().unwrap();
    assert_eq!(rekeyed.revision, 2);

    {
        let mut s = server.state.lock().unwrap();
        let seq = s.next_seq();
        s.sync_log.push(SyncLogEntry {
            seq,
            entity_type: SyncEntityType::Item,
            entity_id: "conf-v".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_500,
        });
    }

    engine.set_vault_master_key(Some(bundle.vmk.clone()));
    let sync_rep = engine.sync_now().await.unwrap();
    assert_eq!(sync_rep.push.applied_count, 1);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    let after_sync = storage.get_item("conf-v").unwrap().unwrap();
    assert_eq!(after_sync.revision, 2);
    assert_eq!(after_sync.content_inline, rekeyed.content_inline);
    assert_eq!(
        after_sync
            .encryption_meta
            .as_ref()
            .and_then(|v| v.get("source_item_id")),
        None
    );

    {
        let mut s = server.state.lock().unwrap();
        s.items.remove("orig-v");
        let del_seq = s.next_seq();
        s.sync_log.push(SyncLogEntry {
            seq: del_seq,
            entity_type: SyncEntityType::Item,
            entity_id: "orig-v".to_owned(),
            op: SyncOp::Delete,
            payload: Some(json!({ "permanent": true })),
            created_at: 2_000,
        });
    }

    let fresh_storage = Arc::new(Storage::open_in_memory().unwrap());
    let fresh_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let fresh_engine = SyncEngine::new(
        fresh_client,
        Arc::clone(&fresh_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();
    fresh_engine.set_vault_master_key(Some(bundle.vmk.clone()));
    fresh_engine.pull_now().await.unwrap();
    assert!(fresh_storage.get_item("orig-v").unwrap().is_none());
    let recovered = fresh_storage.get_item("conf-v").unwrap().unwrap();
    assert_eq!(recovered.revision, 2);
    assert_eq!(fresh_storage.count_outbox_pending().unwrap(), 0);
    let plain = fresh_storage
        .decrypt_e2ee_inline_item(&bundle.vmk, &recovered, None)
        .unwrap();
    assert_eq!(plain.title, "Unlock Conflict");
    assert_eq!(plain.content_inline.as_deref(), Some("UnlockConflictBody"));

    server.shutdown();
}

#[tokio::test]
async fn r2_multipart_upload_chunks_by_part_size_completes_commits_and_aborts_on_error() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let engine = SyncEngine::new(
        client.clone(),
        Arc::clone(&storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.multipart_threshold_bytes = Some(10);
        s.multipart_part_size_bytes = Some(7);
        s.forced_multipart_upload_id = Some("up/1+test=id".to_owned());
    }

    let payload = b"0123456789ABCDEFGH".to_vec();
    let sha = sha256_hex(&payload);
    let uploaded = engine
        .upload_blob(&payload, "video/mp4", false, None)
        .await
        .unwrap();
    assert!(uploaded.uploaded);
    assert!(!uploaded.deduplicated);
    assert_eq!(uploaded.blob.sha256, sha);
    assert_eq!(uploaded.blob.byte_size, payload.len() as u64);
    assert_eq!(
        storage.get_blob_meta(&sha).unwrap().unwrap().byte_size,
        payload.len() as u64
    );

    {
        let s = server.state.lock().unwrap();
        let part_reqs: Vec<&RecordedRequest> = s
            .requests
            .iter()
            .filter(|r| r.method == "PUT" && r.path.contains("/part/"))
            .collect();
        assert_eq!(part_reqs.len(), 3);
        assert_eq!(part_reqs[0].body, b"0123456");
        assert_eq!(part_reqs[1].body, b"789ABCD");
        assert_eq!(part_reqs[2].body, b"EFGH");
        assert!(part_reqs[0].path.contains("up%2F1+test=id"));
        assert!(part_reqs[0].query.contains(&format!("sha256={sha}")));
        assert!(s.multipart_uploads.is_empty());
        assert!(s.aborted_multipart_uploads.is_empty());
    }

    let ranged = client
        .download_blob_range(&sha, ByteRange::Inclusive { start: 5, end: 11 })
        .await
        .unwrap();
    assert_eq!(ranged.status, 206);
    assert_eq!(ranged.bytes, b"56789AB");

    let dedup = engine
        .upload_blob(&payload, "video/mp4", false, None)
        .await
        .unwrap();
    assert!(!dedup.uploaded);
    assert!(dedup.deduplicated);

    let staged_only = b"staged-but-uncommitted-payload".to_vec();
    let staged_sha = sha256_hex(&staged_only);
    {
        let mut s = server.state.lock().unwrap();
        s.staged_r2.insert(
            staged_sha.clone(),
            (staged_only.clone(), "video/mp4".to_owned()),
        );
        s.requests.clear();
    }
    let committed_staged = client
        .upload_blob(&staged_only, "video/mp4", false, None)
        .await
        .unwrap();
    assert!(!committed_staged.uploaded);
    assert_eq!(committed_staged.blob.sha256, staged_sha);
    {
        let s = server.state.lock().unwrap();
        assert_eq!(
            s.requests
                .iter()
                .filter(|r| r.method == "PUT" && r.path.contains("/part/"))
                .count(),
            0
        );
        assert_eq!(
            s.requests
                .iter()
                .filter(|r| r.path == "/v1/blobs/commit")
                .count(),
            1
        );
    }

    let fail_part_payload = b"part-failure-abort-payload".to_vec();
    {
        let mut s = server.state.lock().unwrap();
        s.requests.clear();
        s.aborted_multipart_uploads.clear();
        s.queued_part_failures.push_back((
            2,
            MockHttpResponse::json(500, &json!({ "error": "Transient R2 part failure" })),
        ));
    }
    let part_err = client
        .upload_blob(&fail_part_payload, "video/mp4", false, None)
        .await
        .unwrap_err();
    assert!(matches!(
        part_err,
        SyncError::HttpStatus { status: 500, .. }
    ));
    {
        let s = server.state.lock().unwrap();
        assert_eq!(s.aborted_multipart_uploads.len(), 1);
        assert!(s.multipart_uploads.is_empty());
        assert_eq!(
            s.requests
                .iter()
                .filter(|r| r.method == "PUT" && r.path.contains("/part/"))
                .count(),
            2
        );
        assert_eq!(
            s.requests
                .iter()
                .filter(|r| r.path.ends_with("/complete") || r.path == "/v1/blobs/commit")
                .count(),
            0
        );
    }

    let fail_complete_payload = b"complete-failure-abort-payload".to_vec();
    {
        let mut s = server.state.lock().unwrap();
        s.requests.clear();
        s.aborted_multipart_uploads.clear();
        s.queued_complete_failures.push_back(MockHttpResponse::json(
            400,
            &json!({ "error": "Simulated complete failure" }),
        ));
    }
    let complete_err = client
        .upload_blob(&fail_complete_payload, "video/mp4", false, None)
        .await
        .unwrap_err();
    assert!(matches!(
        complete_err,
        SyncError::HttpStatus { status: 400, .. }
    ));
    {
        let s = server.state.lock().unwrap();
        assert_eq!(s.aborted_multipart_uploads.len(), 1);
        assert!(s.multipart_uploads.is_empty());
        assert_eq!(
            s.requests
                .iter()
                .filter(|r| r.path == "/v1/blobs/commit")
                .count(),
            0
        );
    }

    let over_threshold = vec![0x5Au8; 20 * 1024 * 1024 + 17];
    let over_sha = sha256_hex(&over_threshold);
    {
        let mut s = server.state.lock().unwrap();
        s.requests.clear();
        s.aborted_multipart_uploads.clear();
        s.omit_presign_upload_method = true;
    }
    let over_res = client
        .upload_blob(&over_threshold, "application/octet-stream", false, None)
        .await
        .unwrap();
    assert!(over_res.uploaded);
    assert_eq!(over_res.blob.sha256, over_sha);
    assert_eq!(over_res.blob.byte_size, over_threshold.len() as u64);
    {
        let s = server.state.lock().unwrap();
        let part_reqs: Vec<&RecordedRequest> = s
            .requests
            .iter()
            .filter(|r| r.method == "PUT" && r.path.contains("/part/"))
            .collect();
        assert_eq!(part_reqs.len(), 5);
        assert_eq!(part_reqs[0].body.len(), 5 * 1024 * 1024);
        assert_eq!(part_reqs[4].body.len(), 17);
    }

    server.shutdown();
}

#[tokio::test]
async fn watch_mode_syncs_live_ws_events_reconnects_with_backoff_and_respects_bounds() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "mut-local-pending".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("local.only".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({ "value": 1 })),
                payload: None,
            },
            100,
        )
        .unwrap();

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                delta: DeltaPullConfig::default(),
                outbox: OutboxPushConfig::default(),
                ws: WsListenerConfig {
                    ping_interval: Some(Duration::from_millis(50)),
                    pong_timeout: Some(Duration::from_millis(500)),
                    reconnect_base_delay_ms: 25,
                    reconnect_max_delay_ms: 100,
                    sync_on_connect: true,
                },
                poll_interval: None,
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let (connected_tx, mut connected_rx) = tokio::sync::mpsc::unbounded_channel();

    let engine_task = Arc::clone(&engine);
    let watch_handle = tokio::spawn(async move {
        engine_task
            .watch_with_callback(
                WatchOptions {
                    pull_only: true,
                    max_events: Some(2),
                    timeout: Some(Duration::from_secs(5)),
                },
                shutdown_rx,
                move |note| {
                    if let SyncNotification::Connected { reconnect_attempt } = note {
                        let _ = connected_tx.send(*reconnect_attempt);
                    }
                },
            )
            .await
    });

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), connected_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        0
    );

    {
        let mut s = server.state.lock().unwrap();
        let seq1 = s.next_seq();
        s.items.insert(
            "watch-item-1".to_owned(),
            make_item("watch-item-1", None, "Watch 1", "body 1", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq1,
            entity_type: SyncEntityType::Item,
            entity_id: "watch-item-1".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 1_000,
        });
    }
    server.broadcast_event(&SyncWsEvent {
        seq: 1,
        entity_type: SyncEntityType::Item,
        entity_id: "watch-item-1".to_owned(),
        op: SyncOp::Upsert,
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while storage.get_item("watch-item-1").unwrap().is_none() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    server.drop_ws_connections();
    {
        let mut s = server.state.lock().unwrap();
        let seq2 = s.next_seq();
        s.items.insert(
            "watch-item-2".to_owned(),
            make_item(
                "watch-item-2",
                None,
                "Watch 2",
                "missed during drop",
                1,
                None,
            ),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq2,
            entity_type: SyncEntityType::Item,
            entity_id: "watch-item-2".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 2_000,
        });
    }

    let reconnect_attempt = tokio::time::timeout(Duration::from_secs(2), connected_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(reconnect_attempt >= 1);

    {
        let mut s = server.state.lock().unwrap();
        let seq3 = s.next_seq();
        s.items.insert(
            "watch-item-3".to_owned(),
            make_item("watch-item-3", None, "Watch 3", "after reconnect", 1, None),
        );
        s.sync_log.push(SyncLogEntry {
            seq: seq3,
            entity_type: SyncEntityType::Item,
            entity_id: "watch-item-3".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 3_000,
        });
    }
    server.broadcast_event(&SyncWsEvent {
        seq: 3,
        entity_type: SyncEntityType::Item,
        entity_id: "watch-item-3".to_owned(),
        op: SyncOp::Upsert,
    });

    let report = watch_handle.await.unwrap().unwrap();
    assert_eq!(report.stop_reason, WatchStopReason::MaxEvents);
    assert_eq!(report.events_received, 2);
    assert!(report.reconnect_count >= 1);
    assert_eq!(report.final_seq, 3);
    assert_eq!(
        storage.get_item("watch-item-1").unwrap().unwrap().title,
        "Watch 1"
    );
    assert_eq!(
        storage.get_item("watch-item-2").unwrap().unwrap().title,
        "Watch 2"
    );
    assert_eq!(
        storage.get_item("watch-item-3").unwrap().unwrap().title,
        "Watch 3"
    );
    assert_eq!(storage.count_outbox_pending().unwrap(), 1);
    assert!(server.state.lock().unwrap().configs.is_empty());

    let (_shutdown_tx2, shutdown_rx2) = tokio::sync::watch::channel(false);
    let timeout_report = engine
        .watch(
            WatchOptions {
                pull_only: true,
                max_events: Some(5),
                timeout: Some(Duration::from_millis(80)),
            },
            shutdown_rx2,
        )
        .await
        .unwrap();
    assert_eq!(timeout_report.stop_reason, WatchStopReason::Timeout);
    assert_eq!(timeout_report.events_received, 0);

    let _ = shutdown_tx.send(true);
    let (shutdown_tx3, shutdown_rx3) = tokio::sync::watch::channel(false);
    let shutdown_task = {
        let engine_ref = Arc::clone(&engine);
        tokio::spawn(async move {
            engine_ref
                .watch(WatchOptions::default(), shutdown_rx3)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = shutdown_tx3.send(true);
    let shutdown_report = shutdown_task.await.unwrap().unwrap();
    assert_eq!(shutdown_report.stop_reason, WatchStopReason::Shutdown);

    server.shutdown();
}

#[tokio::test]
async fn watch_uploads_externally_queued_blob_before_pushing_item() {
    let server = MockServer::start("test-token").await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("watch-profile.db");
    let blobs_dir = dir.path().join("blobs");
    let storage = Arc::new(Storage::open(&db_path).unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let engine = Arc::new(
        SyncEngine::new(
            client,
            Arc::clone(&storage),
            SyncEngineConfig {
                blobs_dir: Some(blobs_dir.clone()),
                blob_max_bytes: 64 * 1024 * 1024,
                ws: WsListenerConfig {
                    ping_interval: None,
                    pong_timeout: None,
                    reconnect_base_delay_ms: 25,
                    reconnect_max_delay_ms: 100,
                    sync_on_connect: true,
                },
                ..SyncEngineConfig::default()
            },
        )
        .unwrap(),
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let (connected_tx, mut connected_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pushed_tx, mut pushed_rx) = tokio::sync::mpsc::unbounded_channel();

    let engine_task = Arc::clone(&engine);
    let watch_handle = tokio::spawn(async move {
        engine_task
            .watch_with_callback(
                WatchOptions {
                    pull_only: false,
                    max_events: None,
                    timeout: Some(Duration::from_secs(5)),
                },
                shutdown_rx,
                move |note| match note {
                    SyncNotification::Connected { reconnect_attempt } => {
                        let _ = connected_tx.send(*reconnect_attempt);
                    }
                    SyncNotification::OutboxPushed(report) => {
                        let _ = pushed_tx.send(report.clone());
                    }
                    _ => {}
                },
            )
            .await
    });

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), connected_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        0
    );

    let payload = b"external-process-blob-payload-after-watch-started".to_vec();
    let sha = sha256_hex(&payload);
    {
        let external_storage = Storage::open(&db_path).unwrap();
        let external_cache = BlobCache::new(&blobs_dir, 64 * 1024 * 1024).unwrap();
        let r2_key = BlobMeta::r2_key_for_sha256(&sha).unwrap();
        external_storage
            .upsert_blob_meta(&BlobMeta {
                sha256: sha.clone(),
                r2_key,
                mime_type: "application/octet-stream".to_owned(),
                byte_size: payload.len() as u64,
                is_encrypted: false,
                thumb_r2_key: None,
                created_at: 2_000,
            })
            .unwrap();
        external_cache
            .put(&external_storage, Some(&sha), &payload, false, 2_000)
            .unwrap();
        let created = external_storage
            .create_item(
                ItemCreate {
                    id: Some("ext-blob-item".to_owned()),
                    kind: ItemKind::File,
                    title: Some("External Blob".to_owned()),
                    content_inline: None,
                    blob_sha256: Some(sha.clone()),
                    mime_type: Some("application/octet-stream".to_owned()),
                    metadata: None,
                    extracted_text: None,
                    folder_id: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: None,
                    tags: None,
                    tag_ids: None,
                },
                "cli",
                2_000,
            )
            .unwrap();
        external_storage
            .enqueue_outbox(
                &PushMutation {
                    client_mutation_id: "mut-ext-blob".to_owned(),
                    entity_type: SyncEntityType::Item,
                    entity_id: Some(created.item.id.clone()),
                    op: SyncOp::Upsert,
                    base_revision: None,
                    permanent: None,
                    data: Some(json!({
                        "id": created.item.id,
                        "kind": "file",
                        "title": created.item.title,
                        "content_inline": null,
                        "blob_sha256": sha,
                        "mime_type": "application/octet-stream",
                    })),
                    payload: None,
                },
                2_000,
            )
            .unwrap();
    }

    let pushed_report = tokio::time::timeout(Duration::from_secs(3), pushed_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pushed_report.applied_count, 1);
    assert_eq!(pushed_report.failed_count, 0);

    let outbox_entry = storage.get_outbox_entry("mut-ext-blob").unwrap().unwrap();
    assert_eq!(outbox_entry.status, OutboxStatus::Acked);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    {
        let s = server.state.lock().unwrap();
        assert_eq!(
            s.blobs.get(&sha),
            Some(&(payload.clone(), "application/octet-stream".to_owned()))
        );
        let remote_item = s.items.get("ext-blob-item").unwrap();
        assert_eq!(remote_item.item.blob_sha256.as_deref(), Some(sha.as_str()));

        let presign_idx = s
            .requests
            .iter()
            .position(|r| r.path == "/v1/blobs/presign")
            .unwrap();
        let upload_idx = s
            .requests
            .iter()
            .position(|r| r.path == format!("/v1/blobs/upload/{sha}"))
            .unwrap();
        let commit_idx = s
            .requests
            .iter()
            .position(|r| r.path == "/v1/blobs/commit")
            .unwrap();
        let push_idx = s
            .requests
            .iter()
            .position(|r| r.path == "/v1/sync/push")
            .unwrap();
        assert!(presign_idx < upload_idx);
        assert!(upload_idx < commit_idx);
        assert!(commit_idx < push_idx);
    }

    let _ = shutdown_tx.send(true);
    let watch_report = watch_handle.await.unwrap().unwrap();
    assert_eq!(watch_report.stop_reason, WatchStopReason::Shutdown);
    assert_eq!(watch_report.pushed_acked, 1);

    server.shutdown();
}

#[tokio::test]
async fn blob_thumbnail_upload_and_fetch_handles_201_200_and_404() {
    let server = MockServer::start("test-token").await;
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    let parent_sha = sha256_hex(b"parent-image-bytes");

    let missing = client.fetch_blob_thumbnail(&parent_sha).await.unwrap();
    assert!(missing.is_none());

    let thumb_v1 = b"fake-webp-thumb-v1";
    let created: UploadThumbnailResponse = client
        .upload_blob_thumbnail(&parent_sha, thumb_v1, "image/webp")
        .await
        .unwrap();
    let expected_key = format!(
        "thumbs/{}/{}/{parent_sha}.webp",
        &parent_sha[0..2],
        &parent_sha[2..4]
    );
    assert_eq!(created.sha256, parent_sha);
    assert_eq!(created.thumb_r2_key, expected_key);
    assert_eq!(created.byte_size, thumb_v1.len() as u64);
    assert_eq!(created.mime_type, "image/webp");
    assert!(created.etag.is_some());

    let fetched_v1 = client
        .fetch_blob_thumbnail(&parent_sha)
        .await
        .unwrap()
        .expect("thumbnail should exist after 201 upload");
    assert_eq!(fetched_v1.sha256, parent_sha);
    assert_eq!(fetched_v1.bytes, thumb_v1);
    assert_eq!(fetched_v1.content_type, "image/webp");
    assert!(fetched_v1.etag.is_some());

    let thumb_v2 = b"updated-png-thumb-v2-payload";
    let updated = client
        .upload_blob_thumbnail(&parent_sha, thumb_v2, "image/png")
        .await
        .unwrap();
    assert_eq!(updated.sha256, parent_sha);
    assert_eq!(updated.byte_size, thumb_v2.len() as u64);
    assert_eq!(updated.mime_type, "image/png");

    let fetched_v2 = client
        .fetch_blob_thumbnail(&parent_sha)
        .await
        .unwrap()
        .expect("thumbnail should exist after 200 overwrite");
    assert_eq!(fetched_v2.bytes, thumb_v2);
    assert_eq!(fetched_v2.content_type, "image/png");

    assert!(
        client
            .upload_blob_thumbnail("bad-sha", thumb_v1, "image/webp")
            .await
            .is_err()
    );
    assert!(
        client
            .upload_blob_thumbnail(&parent_sha, b"", "image/webp")
            .await
            .is_err()
    );
    assert!(client.fetch_blob_thumbnail("bad-sha").await.is_err());

    let unauth_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("wrong-token"),
    )
    .unwrap();
    assert!(matches!(
        unauth_client.fetch_blob_thumbnail(&parent_sha).await,
        Err(SyncError::Unauthorized { status: 401, .. })
    ));
    assert!(matches!(
        unauth_client
            .upload_blob_thumbnail(&parent_sha, thumb_v1, "image/webp")
            .await,
        Err(SyncError::Unauthorized { status: 401, .. })
    ));

    server.shutdown();
}

#[tokio::test]
async fn remote_graph_hybrid_search_and_ai_reindex_with_vault_isolation() {
    let server = MockServer::start("test-token").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());

    let folder_a = Folder {
        id: "folder-a".to_owned(),
        parent_id: None,
        name: "Alpha".to_owned(),
        icon: None,
        sort_order: 0,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let folder_b = Folder {
        id: "folder-b".to_owned(),
        parent_id: None,
        name: "Beta".to_owned(),
        icon: None,
        sort_order: 1,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let vault_folder = Folder {
        id: "folder-vault".to_owned(),
        parent_id: None,
        name: "Vault".to_owned(),
        icon: None,
        sort_order: 2,
        is_vault: true,
        ai_index_policy: AiIndexPolicy::Disabled,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let vault_child = Folder {
        id: "folder-vault-child".to_owned(),
        parent_id: Some(vault_folder.id.clone()),
        name: "Vault Child".to_owned(),
        icon: None,
        sort_order: 3,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    for f in [&folder_a, &folder_b, &vault_folder, &vault_child] {
        storage.upsert_folder(f).unwrap();
    }

    let mut note_a = make_item(
        "item-a",
        Some("folder-a"),
        "Coffee Brew",
        "Typica pour over",
        1,
        None,
    );
    note_a.item.ai_index_status = AiIndexStatus::Indexed;
    note_a.tags.push(TagSummary {
        id: "tag-1".to_owned(),
        name: "roast".to_owned(),
        color: None,
    });
    let note_b = make_item("item-b", Some("folder-b"), "Espresso", "Pull shot", 1, None);
    note_a.outgoing_links.push(ItemLinkNeighbor {
        source_item_id: "item-a".to_owned(),
        target_item_id: "item-b".to_owned(),
        link_type: LinkType::Reference,
        context_snippet: Some("[[item-b]]".to_owned()),
        item: LinkedItemSummary {
            id: "item-b".to_owned(),
            title: "Espresso".to_owned(),
            kind: ItemKind::Markdown,
            folder_id: Some("folder-b".to_owned()),
            updated_at: 1_001,
        },
    });

    let mut vault_item = make_item(
        "item-vault",
        Some("folder-vault"),
        ENCRYPTED_TITLE_PLACEHOLDER,
        "ciphertext",
        1,
        None,
    );
    vault_item.item.encryption_mode = EncryptionMode::E2eeV1;
    vault_item.item.ai_index_status = AiIndexStatus::Disabled;

    let vault_child_item = make_item(
        "item-vault-child",
        Some("folder-vault-child"),
        "Scoped Vault Child",
        "secret",
        1,
        None,
    );

    storage.upsert_item(&note_a.item, &[], &[]).unwrap();
    storage.upsert_item(&vault_item.item, &[], &[]).unwrap();
    storage
        .upsert_item(&vault_child_item.item, &[], &[])
        .unwrap();

    {
        let mut g = server.state.lock().unwrap();
        g.items.insert(note_a.item.id.clone(), note_a.clone());
        g.items.insert(note_b.item.id.clone(), note_b.clone());
        g.items
            .insert(vault_item.item.id.clone(), vault_item.clone());
        g.items
            .insert(vault_child_item.item.id.clone(), vault_child_item.clone());
    }

    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let engine = SyncEngine::new(
        client.clone(),
        Arc::clone(&storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    let raw_graph: GraphSnapshot = client.fetch_remote_graph(None).await.unwrap();
    assert_eq!(raw_graph.nodes.len(), 4);
    assert_eq!(raw_graph.edges.len(), 1);

    let filtered_graph = engine.fetch_remote_graph(None).await.unwrap();
    let filtered_ids: std::collections::HashSet<&str> =
        filtered_graph.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        filtered_ids,
        std::collections::HashSet::from(["item-a", "item-b"])
    );
    assert_eq!(filtered_graph.edges.len(), 1);

    let folder_graph = engine.fetch_remote_graph(Some("folder-a")).await.unwrap();
    assert_eq!(folder_graph.nodes.len(), 1);
    assert_eq!(folder_graph.nodes[0].id, "item-a");
    assert!(folder_graph.edges.is_empty());

    assert!(matches!(
        engine.fetch_remote_graph(Some("forbidden-folder")).await,
        Err(SyncError::HttpStatus { status: 403, .. })
    ));

    let fts_res: RemoteSearchResponse = engine
        .remote_search(&RemoteSearchRequest {
            query: "Typica".to_owned(),
            mode: RemoteSearchMode::Fts,
            folder_id: Some("folder-a".to_owned()),
            kind: Some(ItemKind::Markdown),
            tags: Vec::new(),
            limit: 10,
            offset: 0,
        })
        .await
        .unwrap();
    assert_eq!(fts_res.mode_requested, "keyword");
    assert_eq!(fts_res.mode_used, "fts5_only");
    assert_eq!(fts_res.total, 1);
    assert_eq!(fts_res.results[0].item_id, "item-a");
    assert_eq!(fts_res.results[0].fts_rank, Some(1));
    assert!(fts_res.results[0].vector_rank.is_none());

    let sem_res = engine
        .remote_search(&RemoteSearchRequest {
            query: "anything".to_owned(),
            mode: RemoteSearchMode::Semantic,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 10,
            offset: 0,
        })
        .await
        .unwrap();
    assert_eq!(sem_res.mode_requested, "semantic");
    assert_eq!(sem_res.mode_used, "semantic_only");
    assert!(
        sem_res
            .results
            .iter()
            .all(|h| h.item_id != "item-vault" && h.item_id != "item-vault-child")
    );

    let hyb_res = engine
        .remote_search(&RemoteSearchRequest {
            query: "Typica".to_owned(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 20,
            offset: 0,
        })
        .await
        .unwrap();
    assert_eq!(hyb_res.mode_requested, "hybrid");
    assert_eq!(hyb_res.mode_used, "hybrid");
    assert_eq!(hyb_res.results[0].tags, vec!["roast".to_owned()]);

    let status: AiIndexStatusResponse = engine.get_ai_index_status("item-a").await.unwrap();
    assert_eq!(status.item_id, "item-a");
    assert_eq!(status.ai_index_status, AiIndexStatus::Indexed);
    assert!(status.ai_enabled);

    let reindex: AiReindexResponse = engine.trigger_ai_reindex("item-a").await.unwrap();
    assert_eq!(reindex.item_id, "item-a");
    assert!(reindex.queued);
    assert_eq!(reindex.ai_index_status, AiIndexStatus::Pending);

    {
        let mut g = server.state.lock().unwrap();
        g.ai_reindex_overrides.insert(
            "item-b".to_owned(),
            MockHttpResponse::json(
                200,
                &json!({
                    "item_id": "item-b",
                    "queued": false,
                    "ai_index_status": "disabled",
                    "reason": "folder_disabled"
                }),
            ),
        );
    }
    let disabled_reindex = engine.trigger_ai_reindex("item-b").await.unwrap();
    assert!(!disabled_reindex.queued);
    assert_eq!(disabled_reindex.ai_index_status, AiIndexStatus::Disabled);
    assert_eq!(disabled_reindex.reason.as_deref(), Some("folder_disabled"));

    let vault_status_err = engine.get_ai_index_status("item-vault").await.unwrap_err();
    assert!(matches!(vault_status_err, SyncError::VaultForbidden(_)));
    let vault_reindex_err = engine.trigger_ai_reindex("item-vault").await.unwrap_err();
    assert!(matches!(vault_reindex_err, SyncError::VaultForbidden(_)));
    let vault_child_err = engine
        .trigger_ai_reindex("item-vault-child")
        .await
        .unwrap_err();
    assert!(matches!(vault_child_err, SyncError::VaultForbidden(_)));

    assert!(matches!(
        engine.get_ai_index_status("missing-item").await,
        Err(SyncError::HttpStatus { status: 404, .. })
    ));

    let unauth_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("wrong-token"),
    )
    .unwrap();
    assert!(matches!(
        unauth_client.fetch_remote_graph(None).await,
        Err(SyncError::Unauthorized { status: 401, .. })
    ));

    let g = server.state.lock().unwrap();
    assert!(
        !g.requests
            .iter()
            .any(|r| r.path.contains("item-vault") || r.path.contains("item-vault-child"))
    );
    let search_req = g
        .requests
        .iter()
        .find(|r| r.path == "/v1/search")
        .expect("search request recorded");
    let search_body: Value = serde_json::from_slice(&search_req.body).unwrap();
    assert_eq!(search_body["mode"], "keyword");

    drop(g);
    server.shutdown();
}

fn make_search_hit_json(item_id: &str, folder_id: Option<&str>, title: &str) -> Value {
    json!({
        "item_id": item_id,
        "title": title,
        "kind": "markdown",
        "mime_type": "text/markdown",
        "folder_id": folder_id,
        "snippet": title,
        "score": 0.9,
        "fts_rank": 1,
        "vector_rank": null,
        "vector_score": null,
        "tags": [],
        "created_at": 1_000,
        "updated_at": 1_000
    })
}

#[tokio::test]
async fn remote_search_filters_vault_items_before_pagination_and_passes_through_without_vault() {
    let server = MockServer::start("test-token").await;
    let vault_storage = Arc::new(Storage::open_in_memory().unwrap());

    let public_folder = Folder {
        id: "folder-public".to_owned(),
        parent_id: None,
        name: "Public".to_owned(),
        icon: None,
        sort_order: 0,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let vault_folder = Folder {
        id: "folder-vault".to_owned(),
        parent_id: None,
        name: "Vault".to_owned(),
        icon: None,
        sort_order: 1,
        is_vault: true,
        ai_index_policy: AiIndexPolicy::Disabled,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    let vault_child = Folder {
        id: "folder-vault-child".to_owned(),
        parent_id: Some(vault_folder.id.clone()),
        name: "Vault Child".to_owned(),
        icon: None,
        sort_order: 2,
        is_vault: false,
        ai_index_policy: AiIndexPolicy::Inherit,
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    };
    for f in [&public_folder, &vault_folder, &vault_child] {
        vault_storage.upsert_folder(f).unwrap();
    }

    let vault_item = make_item(
        "item-vault",
        Some("folder-vault-child"),
        "Vault Secret",
        "secret",
        1,
        None,
    );
    let public_item = make_item(
        "item-public",
        Some("folder-public"),
        "Public Match",
        "public",
        1,
        None,
    );
    vault_storage
        .upsert_item(&vault_item.item, &[], &[])
        .unwrap();
    vault_storage
        .upsert_item(&public_item.item, &[], &[])
        .unwrap();

    {
        let mut g = server.state.lock().unwrap();
        g.search_results_override = Some(vec![
            make_search_hit_json("item-vault", Some("folder-vault-child"), "Vault Secret"),
            make_search_hit_json("item-public", Some("folder-public"), "Public Match"),
        ]);
    }

    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let vault_engine = SyncEngine::new(
        client.clone(),
        Arc::clone(&vault_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    let page0 = vault_engine
        .remote_search(&RemoteSearchRequest {
            query: "match".to_owned(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 1,
            offset: 0,
        })
        .await
        .unwrap();
    assert_eq!(page0.total, 1);
    assert_eq!(page0.limit, 1);
    assert_eq!(page0.offset, 0);
    assert_eq!(page0.results.len(), 1);
    assert_eq!(page0.results[0].item_id, "item-public");

    let page1 = vault_engine
        .remote_search(&RemoteSearchRequest {
            query: "match".to_owned(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 1,
            offset: 1,
        })
        .await
        .unwrap();
    assert_eq!(page1.total, 1);
    assert_eq!(page1.limit, 1);
    assert_eq!(page1.offset, 1);
    assert!(page1.results.is_empty());

    {
        let mut g = server.state.lock().unwrap();
        let mut multi_page = vec![make_search_hit_json(
            "item-vault",
            Some("folder-vault-child"),
            "Vault Secret",
        )];
        for idx in 0..105 {
            multi_page.push(make_search_hit_json(
                &format!("item-public-{idx}"),
                Some("folder-public"),
                &format!("Public Match {idx}"),
            ));
        }
        g.search_results_override = Some(multi_page);
        g.requests.clear();
    }

    let tail_page = vault_engine
        .remote_search(&RemoteSearchRequest {
            query: "match".to_owned(),
            mode: RemoteSearchMode::Fts,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 2,
            offset: 103,
        })
        .await
        .unwrap();
    assert_eq!(tail_page.total, 105);
    assert_eq!(tail_page.limit, 2);
    assert_eq!(tail_page.offset, 103);
    assert_eq!(
        tail_page
            .results
            .iter()
            .map(|h| h.item_id.as_str())
            .collect::<Vec<_>>(),
        vec!["item-public-103", "item-public-104"]
    );
    {
        let g = server.state.lock().unwrap();
        let offsets: Vec<u64> = g
            .requests
            .iter()
            .filter(|r| r.path == "/v1/search")
            .map(|r| {
                serde_json::from_slice::<Value>(&r.body).unwrap()["offset"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(offsets, vec![0, 100]);
    }

    {
        let mut g = server.state.lock().unwrap();
        g.search_results_override = None;
        g.search_override = Some(json!({
            "query": "match",
            "mode_requested": "hybrid",
            "mode_used": "hybrid",
            "degraded": false,
            "total": 999,
            "limit": 100,
            "offset": 0,
            "results": [
                make_search_hit_json("item-vault", Some("folder-vault-child"), "Vault Secret"),
                make_search_hit_json("item-public", Some("folder-public"), "Public Match")
            ]
        }));
        g.requests.clear();
    }

    let bounded = vault_engine
        .remote_search(&RemoteSearchRequest {
            query: "match".to_owned(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 10,
            offset: 0,
        })
        .await
        .unwrap();
    assert_eq!(bounded.total, 1);
    assert_eq!(bounded.results.len(), 1);
    assert_eq!(bounded.results[0].item_id, "item-public");
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.path == "/v1/search")
            .count(),
        2
    );

    let public_only_storage = Arc::new(Storage::open_in_memory().unwrap());
    public_only_storage.upsert_folder(&public_folder).unwrap();
    public_only_storage
        .upsert_item(&public_item.item, &[], &[])
        .unwrap();
    assert!(!public_only_storage.has_any_vault_scope().unwrap());

    {
        let mut g = server.state.lock().unwrap();
        g.search_override = None;
        g.search_results_override = Some(vec![
            make_search_hit_json("item-public-0", Some("folder-public"), "Public 0"),
            make_search_hit_json("item-public-1", Some("folder-public"), "Public 1"),
        ]);
        g.requests.clear();
    }

    let public_engine = SyncEngine::new(
        client,
        Arc::clone(&public_only_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();
    let passthrough = public_engine
        .remote_search(&RemoteSearchRequest {
            query: "public".to_owned(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 1,
            offset: 1,
        })
        .await
        .unwrap();
    assert_eq!(passthrough.total, 2);
    assert_eq!(passthrough.limit, 1);
    assert_eq!(passthrough.offset, 1);
    assert_eq!(passthrough.results.len(), 1);
    assert_eq!(passthrough.results[0].item_id, "item-public-1");
    {
        let g = server.state.lock().unwrap();
        let search_reqs: Vec<&RecordedRequest> = g
            .requests
            .iter()
            .filter(|r| r.path == "/v1/search")
            .collect();
        assert_eq!(search_reqs.len(), 1);
        let body: Value = serde_json::from_slice(&search_reqs[0].body).unwrap();
        assert_eq!(body["limit"], 1);
        assert_eq!(body["offset"], 1);
    }

    server.shutdown();
}

#[tokio::test]
async fn fetch_remote_graph_excludes_from_vault_nodes_without_local_cache_and_allows_omitted_field()
{
    let server = MockServer::start("test-token").await;
    {
        let mut g = server.state.lock().unwrap();
        g.graph_override = Some(json!({
            "nodes": [
                {
                    "id": "remote-vault-only",
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "folder_id": "remote-vault-folder",
                    "pinned": false,
                    "updated_at": 1_000,
                    "from_vault": true
                },
                {
                    "id": "remote-public-legacy",
                    "title": "Public Legacy Node",
                    "kind": "markdown",
                    "folder_id": null,
                    "pinned": false,
                    "updated_at": 1_001
                }
            ],
            "edges": [
                {
                    "source": "remote-public-legacy",
                    "target": "remote-vault-only",
                    "link_type": "reference",
                    "context_snippet": null
                }
            ]
        }));
    }

    let unsynced_storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let engine = SyncEngine::new(
        client,
        Arc::clone(&unsynced_storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    let graph = engine.fetch_remote_graph(None).await.unwrap();
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.nodes[0].id, "remote-public-legacy");
    assert!(!graph.nodes[0].from_vault);
    assert!(graph.edges.is_empty());

    server.shutdown();
}

#[tokio::test]
async fn remote_config_get_put_ai_global_policy_conflict_scope_and_cache_sync() {
    let server = MockServer::start("test-token").await;
    {
        let mut g = server.state.lock().unwrap();
        g.folder_scoped_token = Some("folder-scoped-token".to_owned());
    }

    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let engine = SyncEngine::new(
        client.clone(),
        Arc::clone(&storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    assert!(
        engine
            .get_remote_config("theme.active")
            .await
            .unwrap()
            .is_none()
    );
    let default_policy: AiGlobalPolicy = engine.get_ai_global_enabled().await.unwrap();
    assert_eq!(default_policy.key, AI_GLOBAL_ENABLED_KEY);
    assert!(default_policy.enabled);
    assert!(!default_policy.configured);
    assert_eq!(default_policy.revision, None);

    assert!(matches!(
        engine.get_remote_config("   ").await,
        Err(SyncError::InvalidRequest(_))
    ));
    assert!(matches!(
        engine
            .put_remote_config("theme.active", "{not-json", None)
            .await,
        Err(SyncError::InvalidRequest(_))
    ));

    let created = engine
        .put_remote_config("theme.active", r#"{"name":"nord","fontSize":16}"#, None)
        .await
        .unwrap();
    assert_eq!(created.key, "theme.active");
    assert_eq!(created.revision, 1);
    assert_eq!(created.value, json!({ "name": "nord", "fontSize": 16 }));

    let cached_theme = engine.get_cached_config("theme.active").unwrap().unwrap();
    assert_eq!(cached_theme.revision, 1);
    assert_eq!(
        cached_theme.value,
        json!({ "name": "nord", "fontSize": 16 })
    );

    let fetched = engine
        .get_remote_config("theme.active")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fetched.revision, 1);

    let updated = engine
        .put_remote_config("theme.active", r#"{"name":"dracula"}"#, Some(1))
        .await
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(
        engine
            .get_cached_config("theme.active")
            .unwrap()
            .unwrap()
            .revision,
        2
    );

    let conflict_err = engine
        .put_remote_config("theme.active", r#"{"name":"solarized"}"#, Some(1))
        .await
        .unwrap_err();
    assert!(conflict_err.is_conflict());
    assert!(matches!(
        conflict_err,
        SyncError::ConfigConflict {
            ref key,
            base_revision: Some(1),
            current_revision: Some(2),
            ..
        } if key == "theme.active"
    ));

    {
        let mut g = server.state.lock().unwrap();
        g.config_conflict_etag_only = true;
    }
    let etag_conflict_err = engine
        .put_remote_config("theme.active", r#"{"name":"paper"}"#, Some(1))
        .await
        .unwrap_err();
    assert!(matches!(
        etag_conflict_err,
        SyncError::ConfigConflict {
            current_revision: Some(2),
            etag: Some(ref etag),
            ..
        } if etag == "\"2\""
    ));
    {
        let mut g = server.state.lock().unwrap();
        g.config_conflict_etag_only = false;
    }

    let disabled_policy = engine.set_ai_global_enabled(false, None).await.unwrap();
    assert!(!disabled_policy.enabled);
    assert!(disabled_policy.configured);
    assert_eq!(disabled_policy.revision, Some(1));
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .configs
            .get("ai.global_enabled")
            .unwrap()
            .value,
        json!(false)
    );
    let cached_policy = engine.get_cached_ai_global_enabled().unwrap();
    assert!(!cached_policy.enabled);
    assert_eq!(cached_policy.revision, Some(1));

    let fetched_policy = engine.get_ai_global_enabled().await.unwrap();
    assert!(!fetched_policy.enabled);
    assert_eq!(fetched_policy.revision, Some(1));

    let reenabled = engine.set_ai_global_enabled(true, Some(1)).await.unwrap();
    assert!(reenabled.enabled);
    assert_eq!(reenabled.revision, Some(2));
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .configs
            .get("ai.global_enabled")
            .unwrap()
            .value,
        json!(true)
    );

    {
        let mut g = server.state.lock().unwrap();
        g.configs.insert(
            "ai.global_enabled".to_owned(),
            ConfigEntry {
                key: "ai.global_enabled".to_owned(),
                value: json!({ "enabled": false }),
                revision: 3,
                updated_at: 9_000,
            },
        );
    }
    let obj_policy = client.get_ai_global_enabled().await.unwrap();
    assert!(!obj_policy.enabled);
    assert_eq!(obj_policy.revision, Some(3));

    {
        let mut g = server.state.lock().unwrap();
        g.configs.remove("ai.global_enabled");
    }
    let cleared_policy = engine.get_ai_global_enabled().await.unwrap();
    assert!(cleared_policy.enabled);
    assert!(!cleared_policy.configured);
    assert!(engine.get_cached_ai_global_enabled().unwrap().enabled);
    assert!(!engine.get_cached_ai_global_enabled().unwrap().configured);

    let scoped_client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("folder-scoped-token"),
    )
    .unwrap();
    let get_scope_err = scoped_client
        .get_remote_config("theme.active")
        .await
        .unwrap_err();
    assert!(get_scope_err.is_scope_forbidden());
    assert!(matches!(
        get_scope_err,
        SyncError::ScopeForbidden { status: 403, .. }
    ));

    let put_scope_err = scoped_client
        .set_ai_global_enabled(false, None)
        .await
        .unwrap_err();
    assert!(put_scope_err.is_scope_forbidden());

    let unauth_client =
        SyncHttpClient::new(SyncClientConfig::new(&server.base_url).with_bearer_token("bad-token"))
            .unwrap();
    assert!(matches!(
        unauth_client.get_ai_global_enabled().await,
        Err(SyncError::Unauthorized { status: 401, .. })
    ));

    server.shutdown();
}

#[tokio::test]
async fn remote_config_refresh_preserves_pending_local_edit() {
    let server = MockServer::start("test-token").await;
    {
        let mut g = server.state.lock().unwrap();
        g.configs.insert(
            "theme.active".to_owned(),
            ConfigEntry {
                key: "theme.active".to_owned(),
                value: json!("nord"),
                revision: 1,
                updated_at: 1_000,
            },
        );
        g.configs.insert(
            AI_GLOBAL_ENABLED_KEY.to_owned(),
            ConfigEntry {
                key: AI_GLOBAL_ENABLED_KEY.to_owned(),
                value: json!(true),
                revision: 1,
                updated_at: 1_000,
            },
        );
    }

    let storage = Arc::new(Storage::open_in_memory().unwrap());
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let engine =
        SyncEngine::new(client, Arc::clone(&storage), SyncEngineConfig::default()).unwrap();

    let remote_theme = engine
        .get_remote_config("theme.active")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remote_theme.value, json!("nord"));
    assert_eq!(remote_theme.revision, 1);
    let remote_ai = engine.get_ai_global_enabled().await.unwrap();
    assert!(remote_ai.enabled);
    assert_eq!(remote_ai.revision, Some(1));

    let local_theme = storage
        .set_config("theme.active", json!("dracula"), Some(1), 2_000)
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "cfg-theme-local-1".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some("theme.active".to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(serde_json::to_value(&local_theme).unwrap()),
                payload: None,
            },
            2_000,
        )
        .unwrap();

    let local_ai = storage
        .set_config(AI_GLOBAL_ENABLED_KEY, json!(false), Some(1), 2_000)
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "cfg-ai-local-1".to_owned(),
                entity_type: SyncEntityType::Config,
                entity_id: Some(AI_GLOBAL_ENABLED_KEY.to_owned()),
                op: SyncOp::Upsert,
                base_revision: Some(1),
                permanent: None,
                data: Some(serde_json::to_value(&local_ai).unwrap()),
                payload: None,
            },
            2_000,
        )
        .unwrap();

    assert!(storage.has_pending_config_outbox("theme.active").unwrap());
    assert!(
        storage
            .has_pending_config_outbox(AI_GLOBAL_ENABLED_KEY)
            .unwrap()
    );

    let refreshed_theme = engine
        .get_remote_config("theme.active")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed_theme.value, json!("nord"));
    assert_eq!(refreshed_theme.revision, 1);

    let cached_theme = engine.get_cached_config("theme.active").unwrap().unwrap();
    assert_eq!(cached_theme.value, json!("dracula"));
    assert_eq!(cached_theme.revision, 2);

    let refreshed_ai = engine.get_ai_global_enabled().await.unwrap();
    assert!(refreshed_ai.enabled);
    assert_eq!(refreshed_ai.revision, Some(1));

    let cached_ai = engine.get_cached_ai_global_enabled().unwrap();
    assert!(!cached_ai.enabled);
    assert!(cached_ai.configured);
    assert_eq!(cached_ai.revision, Some(2));

    let push_res = push_outbox_once(
        engine.client(),
        &storage,
        &OutboxPushConfig::default(),
        3_000,
    )
    .await
    .unwrap();
    assert_eq!(push_res.applied_count, 2);
    assert!(!storage.has_pending_config_outbox("theme.active").unwrap());
    assert!(
        !storage
            .has_pending_config_outbox(AI_GLOBAL_ENABLED_KEY)
            .unwrap()
    );

    {
        let mut g = server.state.lock().unwrap();
        g.configs.insert(
            "theme.active".to_owned(),
            ConfigEntry {
                key: "theme.active".to_owned(),
                value: json!("solarized"),
                revision: 3,
                updated_at: 4_000,
            },
        );
    }
    let post_sync_theme = engine
        .get_remote_config("theme.active")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(post_sync_theme.value, json!("solarized"));
    assert_eq!(
        engine
            .get_cached_config("theme.active")
            .unwrap()
            .unwrap()
            .value,
        json!("solarized")
    );

    server.shutdown();
}

#[tokio::test]
async fn delta_pull_carries_config_deletion_and_recreation_evidence_across_pages() {
    let server = MockServer::start("test-token").await;
    let storage = Storage::open_in_memory().unwrap();
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();

    for (key, rev, val) in [
        ("theme.active", 5, json!("dark")),
        ("boundary.key", 3, json!("old")),
        ("ooo.key", 5, json!("latest")),
        ("gone.key", 2, json!("bye")),
        ("temp.key", 4, json!("temp")),
    ] {
        storage
            .upsert_config_from_sync(&ConfigEntry {
                key: key.to_owned(),
                value: val,
                revision: rev,
                updated_at: 1_000,
            })
            .unwrap();
    }

    let page1 = apply_delta_page_with_vmk(
        &storage,
        &SyncDeltaResponse {
            since_seq: 0,
            latest_seq: 4,
            has_more: false,
            entries: vec![
                SyncLogEntry {
                    seq: 1,
                    entity_type: SyncEntityType::Config,
                    entity_id: "theme.active".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 2_000,
                },
                SyncLogEntry {
                    seq: 2,
                    entity_type: SyncEntityType::Config,
                    entity_id: "theme.active".to_owned(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 2_001,
                },
                SyncLogEntry {
                    seq: 3,
                    entity_type: SyncEntityType::Config,
                    entity_id: "boundary.key".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 2_002,
                },
                SyncLogEntry {
                    seq: 4,
                    entity_type: SyncEntityType::Config,
                    entity_id: "ooo.key".to_owned(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 2_003,
                },
            ],
            entities: SyncDeltaEntities {
                items: vec![],
                folders: vec![],
                tags: vec![],
                config: vec![
                    ConfigEntry {
                        key: "theme.active".to_owned(),
                        value: json!("monokai"),
                        revision: 1,
                        updated_at: 2_001,
                    },
                    ConfigEntry {
                        key: "boundary.key".to_owned(),
                        value: json!("recreated"),
                        revision: 1,
                        updated_at: 2_003,
                    },
                    ConfigEntry {
                        key: "ooo.key".to_owned(),
                        value: json!("stale"),
                        revision: 4,
                        updated_at: 1_500,
                    },
                ],
            },
        },
        None,
        2_005,
    )
    .unwrap();

    assert_eq!(page1.configs_upserted, 3);
    assert_eq!(page1.configs_deleted, 0);
    assert_eq!(
        page1.deleted_config_keys,
        BTreeSet::from(["boundary.key".to_owned(), "theme.active".to_owned()])
    );
    assert_eq!(
        page1.recreated_config_keys,
        BTreeSet::from(["boundary.key".to_owned(), "theme.active".to_owned()])
    );
    let epochs_after_page1 = storage.get_config_delete_epochs().unwrap();
    assert_eq!(epochs_after_page1.get("theme.active").copied(), Some(1));
    assert_eq!(epochs_after_page1.get("boundary.key").copied(), Some(1));
    assert_eq!(epochs_after_page1.get("ooo.key").copied(), None);

    {
        let mut s = server.state.lock().unwrap();
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 4,
            latest_seq: 6,
            has_more: true,
            entries: vec![
                SyncLogEntry {
                    seq: 5,
                    entity_type: SyncEntityType::Config,
                    entity_id: "theme.active".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 3_000,
                },
                SyncLogEntry {
                    seq: 6,
                    entity_type: SyncEntityType::Config,
                    entity_id: "gone.key".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 3_001,
                },
            ],
            entities: SyncDeltaEntities::default(),
        });
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 6,
            latest_seq: 7,
            has_more: false,
            entries: vec![SyncLogEntry {
                seq: 7,
                entity_type: SyncEntityType::Config,
                entity_id: "theme.active".to_owned(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 3_002,
            }],
            entities: SyncDeltaEntities {
                items: vec![],
                folders: vec![],
                tags: vec![],
                config: vec![ConfigEntry {
                    key: "theme.active".to_owned(),
                    value: json!("nord"),
                    revision: 1,
                    updated_at: 3_002,
                }],
            },
        });
    }

    let report = pull_delta_all_with_vmk(&client, &storage, &DeltaPullConfig::default(), None)
        .await
        .unwrap();
    assert_eq!(report.pages_fetched, 2);
    assert_eq!(report.configs_deleted, 2);
    assert_eq!(report.configs_upserted, 1);
    assert_eq!(
        report.deleted_config_keys,
        BTreeSet::from(["gone.key".to_owned(), "theme.active".to_owned()])
    );
    assert_eq!(
        report.recreated_config_keys,
        BTreeSet::from(["theme.active".to_owned()])
    );
    assert_eq!(
        storage.get_config("theme.active").unwrap().unwrap().value,
        json!("nord")
    );
    assert!(storage.get_config("gone.key").unwrap().is_none());
    let epochs_after_multi = storage.get_config_delete_epochs().unwrap();
    assert_eq!(epochs_after_multi.get("theme.active").copied(), Some(2));
    assert_eq!(epochs_after_multi.get("gone.key").copied(), Some(1));

    {
        let mut s = server.state.lock().unwrap();
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 7,
            latest_seq: 9,
            has_more: true,
            entries: vec![
                SyncLogEntry {
                    seq: 8,
                    entity_type: SyncEntityType::Config,
                    entity_id: "temp.key".to_owned(),
                    op: SyncOp::Delete,
                    payload: None,
                    created_at: 4_000,
                },
                SyncLogEntry {
                    seq: 9,
                    entity_type: SyncEntityType::Config,
                    entity_id: "temp.key".to_owned(),
                    op: SyncOp::Upsert,
                    payload: None,
                    created_at: 4_001,
                },
            ],
            entities: SyncDeltaEntities {
                items: vec![],
                folders: vec![],
                tags: vec![],
                config: vec![ConfigEntry {
                    key: "temp.key".to_owned(),
                    value: json!("temp-v2"),
                    revision: 1,
                    updated_at: 4_001,
                }],
            },
        });
        s.queued_delta_responses.push_back(SyncDeltaResponse {
            since_seq: 9,
            latest_seq: 10,
            has_more: false,
            entries: vec![SyncLogEntry {
                seq: 10,
                entity_type: SyncEntityType::Config,
                entity_id: "temp.key".to_owned(),
                op: SyncOp::Delete,
                payload: None,
                created_at: 4_002,
            }],
            entities: SyncDeltaEntities::default(),
        });
    }

    let report2 = pull_delta_all_with_vmk(&client, &storage, &DeltaPullConfig::default(), None)
        .await
        .unwrap();
    assert_eq!(
        report2.deleted_config_keys,
        BTreeSet::from(["temp.key".to_owned()])
    );
    assert!(report2.recreated_config_keys.is_empty());
    assert!(storage.get_config("temp.key").unwrap().is_none());
    assert_eq!(
        storage
            .get_config_delete_epochs()
            .unwrap()
            .get("temp.key")
            .copied(),
        Some(2)
    );

    server.shutdown();
}

#[tokio::test]
async fn verify_remote_vault_params_and_collect_rekeyed_revisions_enforce_consistency() {
    let server = MockServer::start("test-token").await;
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let storage = Storage::open_in_memory().unwrap();
    let old_bundle = setup_vault_credentials("OldPass!123", KdfParams::interactive()).unwrap();
    let new_bundle = setup_vault_credentials("NewPass!456", KdfParams::interactive()).unwrap();
    let other_bundle = setup_vault_credentials("OtherPass!789", KdfParams::interactive()).unwrap();

    verify_remote_vault_params_match_local(&client, &storage, &old_bundle.vmk)
        .await
        .expect("unconfigured remote vault should allow rotation");

    storage
        .set_sync_state(SYNC_STATE_VAULT_SALT, &old_bundle.vault_kdf_salt, 100)
        .unwrap();
    storage
        .set_sync_state(SYNC_STATE_VAULT_CHECK, &old_bundle.vault_key_check, 100)
        .unwrap();
    storage
        .set_sync_state(
            SYNC_STATE_VAULT_WRAPPED_RECOVERY,
            &old_bundle.wrapped_vmk_by_recovery,
            100,
        )
        .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": old_bundle.vault_kdf_salt,
            "vault_key_check": old_bundle.vault_key_check,
            "updated_at": 1_000
        }));
    }

    verify_remote_vault_params_match_local(&client, &storage, &old_bundle.vmk)
        .await
        .expect("matching local and remote vault params should pass");

    let wrong_vmk_err =
        verify_remote_vault_params_match_local(&client, &storage, &other_bundle.vmk)
            .await
            .unwrap_err();
    assert!(matches!(wrong_vmk_err, SyncError::VaultParamsMismatch(_)));

    {
        let mut s = server.state.lock().unwrap();
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": other_bundle.vault_kdf_salt,
            "vault_key_check": other_bundle.vault_key_check,
            "updated_at": 2_000
        }));
    }
    let mismatch_err = verify_remote_vault_params_match_local(&client, &storage, &old_bundle.vmk)
        .await
        .unwrap_err();
    assert!(matches!(mismatch_err, SyncError::VaultParamsMismatch(_)));

    let enc1 = encrypt_inline_item(
        &old_bundle.vmk,
        "vk_1",
        "sync-vault-item-1",
        "Title 1",
        Some("Body 1"),
    )
    .unwrap();
    storage
        .create_item(
            ItemCreate {
                id: Some("sync-vault-item-1".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: Some("text/markdown".to_owned()),
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc1.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc1.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();

    let enc_src = encrypt_inline_item(
        &old_bundle.vmk,
        "vk_1",
        "source-item-id",
        "Conflict Title",
        Some("Conflict Body"),
    )
    .unwrap();
    let mut conflict_meta = enc_src.encryption_meta.clone();
    conflict_meta.source_item_id = Some("source-item-id".to_owned());
    storage
        .create_item(
            ItemCreate {
                id: Some("sync-conflict-item-1".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: Some("text/markdown".to_owned()),
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_owned()),
                content_inline: enc_src.content_inline.clone(),
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1_000,
        )
        .unwrap();

    {
        let mut s = server.state.lock().unwrap();
        s.revisions.insert(
            "sync-vault-item-1".to_owned(),
            vec![
                json!({
                    "id": "rev-norm-1",
                    "item_id": "sync-vault-item-1",
                    "revision": 1,
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": serde_json::to_value(&enc1.encryption_meta).unwrap(),
                    "content_inline": enc1.content_inline,
                }),
                json!({
                    "id": "rev-plain-2",
                    "item_id": "sync-vault-item-1",
                    "revision": 2,
                    "encryption_mode": "none",
                    "encryption_meta": null,
                    "content_inline": "plain",
                }),
            ],
        );
        s.revisions.insert(
            "sync-conflict-item-1".to_owned(),
            vec![json!({
                "id": "rev-conflict-1",
                "item_id": "sync-conflict-item-1",
                "revision": 1,
                "encryption_mode": "e2ee_v1",
                "encryption_meta": serde_json::to_value(&conflict_meta).unwrap(),
                "content_inline": enc_src.content_inline,
            })],
        );
    }

    let collected =
        collect_rekeyed_remote_revisions(&client, &storage, &old_bundle.vmk, &new_bundle.vmk)
            .await
            .unwrap();
    assert_eq!(collected.len(), 2);
    let norm = collected.iter().find(|r| r.id == "rev-norm-1").unwrap();
    assert!(norm.content_inline.is_none());
    let norm_meta: typica_crypto::EncryptionMeta =
        serde_json::from_str(&norm.encryption_meta_json).unwrap();
    assert!(unwrap_dek(&new_bundle.vmk, &norm_meta.wrapped_dek, "sync-vault-item-1").is_ok());

    let conf = collected.iter().find(|r| r.id == "rev-conflict-1").unwrap();
    assert!(conf.content_inline.is_some());
    let conf_meta: typica_crypto::EncryptionMeta =
        serde_json::from_str(&conf.encryption_meta_json).unwrap();
    assert!(conf_meta.source_item_id.is_none());
    let dec_conf = decrypt_inline_item(
        &new_bundle.vmk,
        "sync-conflict-item-1",
        conf.content_inline.as_deref(),
        &conf_meta,
    )
    .unwrap();
    assert_eq!(dec_conf.title, "Conflict Title");
    assert_eq!(dec_conf.content_inline.as_deref(), Some("Conflict Body"));

    {
        let mut s = server.state.lock().unwrap();
        let bad_enc = encrypt_inline_item(
            &other_bundle.vmk,
            "vk_1",
            "sync-vault-item-1",
            "Bad",
            Some("BadBody"),
        )
        .unwrap();
        s.revisions
            .get_mut("sync-vault-item-1")
            .unwrap()
            .push(json!({
                "id": "rev-corrupt-remote",
                "item_id": "sync-vault-item-1",
                "revision": 3,
                "encryption_mode": "e2ee_v1",
                "encryption_meta": serde_json::to_value(&bad_enc.encryption_meta).unwrap(),
                "content_inline": bad_enc.content_inline,
            }));
    }

    let err = collect_rekeyed_remote_revisions(&client, &storage, &old_bundle.vmk, &new_bundle.vmk)
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::VaultConflict(_)));
    assert!(err.to_string().contains("rev-corrupt-remote"));

    server.shutdown();
}

#[tokio::test]
async fn rotate_vault_with_remote_sync_handles_pre_sync_rekeyed_revisions_and_incomplete_push() {
    let server = MockServer::start("test-token").await;
    let client = SyncHttpClient::new(
        SyncClientConfig::new(&server.base_url).with_bearer_token("test-token"),
    )
    .unwrap();
    let dir = tempdir().unwrap();
    let storage = Arc::new(Storage::open(dir.path().join("sync-rotate.db")).unwrap());
    let engine = SyncEngine::new(
        client.clone(),
        Arc::clone(&storage),
        SyncEngineConfig::default(),
    )
    .unwrap();

    let bundle1 = setup_vault_credentials("PassOne!123", KdfParams::interactive()).unwrap();
    storage
        .set_sync_state(SYNC_STATE_VAULT_SALT, &bundle1.vault_kdf_salt, 100)
        .unwrap();
    storage
        .set_sync_state(SYNC_STATE_VAULT_CHECK, &bundle1.vault_key_check, 100)
        .unwrap();
    storage
        .set_sync_state(
            SYNC_STATE_VAULT_WRAPPED_RECOVERY,
            &bundle1.wrapped_vmk_by_recovery,
            100,
        )
        .unwrap();

    let remote_enc = encrypt_inline_item(
        &bundle1.vmk,
        "vk_1",
        "remote-e2ee-1",
        "Remote Secret",
        Some("Remote Secret Body"),
    )
    .unwrap();
    {
        let mut s = server.state.lock().unwrap();
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": bundle1.vault_kdf_salt,
            "vault_key_check": bundle1.vault_key_check,
            "updated_at": 100
        }));
        let detail = ItemDetail {
            item: Item {
                id: "remote-e2ee-1".to_owned(),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: "text/markdown".to_owned(),
                title: ENCRYPTED_TITLE_PLACEHOLDER.to_owned(),
                content_inline: remote_enc.content_inline.clone(),
                blob_sha256: None,
                blob_url: None,
                byte_size: 20,
                metadata: json!({}),
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&remote_enc.encryption_meta).unwrap()),
                ai_index_status: AiIndexStatus::Disabled,
                revision: 1,
                pinned: false,
                created_at: 100,
                updated_at: 100,
                deleted_at: None,
            },
            tags: Vec::new(),
            backlinks: Vec::new(),
            outgoing_links: Vec::new(),
        };
        let seq = s.next_seq();
        s.items.insert("remote-e2ee-1".to_owned(), detail);
        s.sync_log.push(SyncLogEntry {
            seq,
            entity_type: SyncEntityType::Item,
            entity_id: "remote-e2ee-1".to_owned(),
            op: SyncOp::Upsert,
            payload: None,
            created_at: 100,
        });
        s.revisions.insert(
            "remote-e2ee-1".to_owned(),
            vec![json!({
                "id": "rev-remote-1",
                "item_id": "remote-e2ee-1",
                "revision": 1,
                "encryption_mode": "e2ee_v1",
                "encryption_meta": serde_json::to_value(&remote_enc.encryption_meta).unwrap(),
                "content_inline": remote_enc.content_inline,
            })],
        );
    }

    let report = rotate_vault_with_remote_sync(
        &engine,
        &bundle1.vmk,
        "PassTwo!456",
        KdfParams::interactive(),
        "sync-test",
    )
    .await
    .unwrap();
    assert_eq!(report.rekeyed_items, 1);
    assert_eq!(report.rekeyed_revisions_count, 1);
    assert!(report.synced_remote);
    assert_eq!(report.pushed_acked, 1);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    {
        let s = server.state.lock().unwrap();
        let setup_req = s.last_vault_setup_body.as_ref().unwrap();
        assert_eq!(setup_req["overwrite"], true);
        assert_eq!(setup_req["rekeyed_revisions"].as_array().unwrap().len(), 1);
        let rev_meta: typica_crypto::EncryptionMeta =
            serde_json::from_value(s.revisions["remote-e2ee-1"][0]["encryption_meta"].clone())
                .unwrap();
        assert!(unwrap_dek(&report.new_vmk, &rev_meta.wrapped_dek, "remote-e2ee-1").is_ok());
        let item_meta: typica_crypto::EncryptionMeta = serde_json::from_value(
            s.items["remote-e2ee-1"]
                .item
                .encryption_meta
                .clone()
                .unwrap(),
        )
        .unwrap();
        assert!(unwrap_dek(&report.new_vmk, &item_meta.wrapped_dek, "remote-e2ee-1").is_ok());
    }

    {
        let mut s = server.state.lock().unwrap();
        s.queued_push_failures
            .push_back(MockHttpResponse::json(503, &json!({ "error": "busy" })));
    }
    let incomplete = rotate_vault_with_remote_sync(
        &engine,
        &report.new_vmk,
        "PassThree!789",
        KdfParams::interactive(),
        "sync-test",
    )
    .await
    .unwrap_err();
    match incomplete {
        SyncError::IncompleteVaultRotation(info) => {
            assert_eq!(info.rekeyed_items, 1);
            assert_eq!(info.rekeyed_revisions_count, 2);
            assert_eq!(info.retried_count, 1);
            assert_eq!(info.pending_outbox, 1);
            assert_eq!(storage.count_outbox_pending().unwrap(), 1);
            engine.set_vault_master_key(Some(info.new_vmk.clone()));
            tokio::time::sleep(Duration::from_millis(600)).await;
            let push = engine.push_now().await.unwrap();
            assert_eq!(push.applied_count, 1);
            assert_eq!(storage.count_outbox_pending().unwrap(), 0);
        }
        other => panic!("expected IncompleteVaultRotation, got {other:?}"),
    }

    server.shutdown();
}

#[tokio::test]
async fn sync_pushes_folder_upsert_and_tag_delete_mutations() {
    let server = MockServer::start("tok_org_sync").await;
    let storage = Arc::new(Storage::open_in_memory().unwrap());

    let parent = storage
        .create_folder(
            typica_model::FolderCreate {
                id: Some("fld-parent".to_owned()),
                parent_id: None,
                name: "Parent".to_owned(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: Some(AiIndexPolicy::Inherit),
            },
            1_000,
        )
        .unwrap();
    let child = storage
        .create_folder(
            typica_model::FolderCreate {
                id: Some("fld-child".to_owned()),
                parent_id: Some(Some(parent.id.clone())),
                name: "Child".to_owned(),
                icon: Some(Some("folder".to_owned())),
                sort_order: Some(1),
                is_vault: Some(false),
                ai_index_policy: Some(AiIndexPolicy::Inherit),
            },
            1_100,
        )
        .unwrap();
    let patched = storage
        .patch_folder(
            &child.id,
            typica_model::FolderPatch {
                parent_id: Some(None),
                name: Some("Child Renamed".to_owned()),
                icon: Some(Some("sparkles".to_owned())),
                sort_order: Some(9),
                is_vault: None,
                ai_index_policy: Some(AiIndexPolicy::Enabled),
            },
            1_200,
        )
        .unwrap();

    let tag_soft = storage
        .create_tag(Some("tag-soft"), "soft-tag", Some("#abcdef"), 1_000)
        .unwrap();
    let tag_perm = storage
        .create_tag(Some("tag-perm"), "perm-tag", None, 1_000)
        .unwrap();

    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-fld-parent".to_owned(),
                entity_type: SyncEntityType::Folder,
                entity_id: Some(parent.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(serde_json::to_value(&parent).unwrap()),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-fld-child-upd".to_owned(),
                entity_type: SyncEntityType::Folder,
                entity_id: Some(patched.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(serde_json::to_value(&patched).unwrap()),
                payload: None,
            },
            1_200,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-tag-soft-crt".to_owned(),
                entity_type: SyncEntityType::Tag,
                entity_id: Some(tag_soft.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(serde_json::to_value(&tag_soft).unwrap()),
                payload: None,
            },
            1_000,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-tag-perm-crt".to_owned(),
                entity_type: SyncEntityType::Tag,
                entity_id: Some(tag_perm.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(serde_json::to_value(&tag_perm).unwrap()),
                payload: None,
            },
            1_000,
        )
        .unwrap();

    storage.delete_tag(&tag_soft.id, false, 1_300).unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-tag-soft-del".to_owned(),
                entity_type: SyncEntityType::Tag,
                entity_id: Some(tag_soft.id.clone()),
                op: SyncOp::Delete,
                base_revision: None,
                permanent: Some(false),
                data: None,
                payload: None,
            },
            1_300,
        )
        .unwrap();

    storage.delete_tag(&tag_perm.id, true, 1_400).unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-tag-perm-del".to_owned(),
                entity_type: SyncEntityType::Tag,
                entity_id: Some(tag_perm.id.clone()),
                op: SyncOp::Delete,
                base_revision: None,
                permanent: Some(true),
                data: None,
                payload: None,
            },
            1_400,
        )
        .unwrap();

    let mut cfg = SyncClientConfig::new(server.base_url.clone());
    cfg.bearer_token = Some("tok_org_sync".to_owned());
    let client = SyncHttpClient::new(cfg).unwrap();
    let engine =
        SyncEngine::new(client, Arc::clone(&storage), SyncEngineConfig::default()).unwrap();

    let rep = engine.push_now().await.unwrap();
    assert_eq!(rep.applied_count, 6);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);

    {
        let s = server.state.lock().unwrap();
        let srv_child = s.folders.get(&child.id).expect("child folder pushed");
        assert_eq!(srv_child.name, "Child Renamed");
        assert_eq!(srv_child.parent_id, None);
        assert_eq!(srv_child.icon.as_deref(), Some("sparkles"));
        assert_eq!(srv_child.sort_order, 9);
        assert_eq!(srv_child.ai_index_policy, AiIndexPolicy::Enabled);

        let srv_soft = s.tags.get(&tag_soft.id).expect("soft-deleted tag exists");
        assert!(srv_soft.deleted_at.is_some());
        assert!(!s.tags.contains_key(&tag_perm.id));
    }

    server.shutdown();
}

#[tokio::test]
async fn vault_transition_is_blocked_while_outbox_claimed_during_blob_upload() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("claim-during-blob.db");
    let blobs_dir = dir.path().join("blobs");
    let storage = Arc::new(Storage::open(&db_path).unwrap());
    let cache = BlobCache::new(&blobs_dir, 4 * 1024 * 1024).unwrap();
    let blob_entry = cache
        .put(&storage, None, b"blob-payload-for-claim", false, 100)
        .unwrap();
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: blob_entry.sha256.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&blob_entry.sha256).unwrap(),
            mime_type: "text/plain".to_owned(),
            byte_size: blob_entry.byte_size,
            is_encrypted: false,
            thumb_r2_key: None,
            created_at: 100,
        })
        .unwrap();

    let bundle = setup_vault_credentials("claim-pass", KdfParams::interactive()).unwrap();
    let vault = storage
        .create_folder(
            typica_model::FolderCreate {
                id: Some("vault-claim-blob".to_owned()),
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
    let plain_item = storage
        .create_item(
            ItemCreate {
                id: Some("plain-race-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("RacePlainTitle".to_owned()),
                content_inline: Some("RacePlainBody".to_owned()),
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
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-blob-head".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some("blob-item-head".to_owned()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": "blob-item-head",
                    "kind": "file",
                    "title": "Blob Head",
                    "blob_sha256": blob_entry.sha256,
                    "mime_type": "text/plain",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            100,
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-plain-race".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(plain_item.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": plain_item.item.id,
                    "kind": "markdown",
                    "title": "RacePlainTitle",
                    "content_inline": "RacePlainBody",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            101,
        )
        .unwrap();

    let server = MockServer::start("tok_claim_blob").await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    server.state.lock().unwrap().blob_presign_gate =
        Some((Arc::clone(&entered), Arc::clone(&release)));

    let mut cfg = SyncClientConfig::new(server.base_url.clone());
    cfg.bearer_token = Some("tok_claim_blob".to_owned());
    let client = SyncHttpClient::new(cfg).unwrap();
    let engine = SyncEngine::new(
        client,
        Arc::clone(&storage),
        SyncEngineConfig {
            blobs_dir: Some(blobs_dir),
            blob_max_bytes: 4 * 1024 * 1024,
            ..SyncEngineConfig::default()
        },
    )
    .unwrap();

    let push_task = tokio::spawn(async move { engine.push_now().await });
    entered.notified().await;

    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &plain_item.item.id,
        "RacePlainTitle",
        Some("RacePlainBody"),
    )
    .unwrap();
    let blocked = storage.patch_item_for_vault_transition(
        &plain_item.item.id,
        typica_model::ItemPatch {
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
        120,
        typica_storage::VaultTransitionOptions {
            vmk: &bundle.vmk,
            key_id: "vk_1",
            client_mutation_id: "m-vault-race",
            fallback_base_revision: None,
        },
    );
    assert!(matches!(
        blocked,
        Err(typica_storage::StorageError::Conflict(_))
    ));
    assert_eq!(
        storage
            .get_outbox_entry("m-plain-race")
            .unwrap()
            .unwrap()
            .status,
        OutboxStatus::InFlight
    );

    release.notify_one();
    let rep = push_task.await.unwrap().unwrap();
    assert_eq!(rep.applied_count, 2);
    assert_eq!(storage.count_outbox_pending().unwrap(), 0);
    server.shutdown();
}

#[tokio::test]
async fn lost_response_plaintext_mutation_must_reconcile_before_vault_move() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("lost-response-vault.db");
    let storage = Arc::new(Storage::open(&db_path).unwrap());
    let bundle = setup_vault_credentials("lost-resp-pass", KdfParams::interactive()).unwrap();
    let vault = storage
        .create_folder(
            typica_model::FolderCreate {
                id: Some("vault-lost-resp".to_owned()),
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
    let item = storage
        .create_item(
            ItemCreate {
                id: Some("lost-resp-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("LostRespTitle".to_owned()),
                content_inline: Some("LostRespBody".to_owned()),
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
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-lost-plain-1".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": item.item.id,
                    "kind": "markdown",
                    "title": "LostRespTitle",
                    "content_inline": "LostRespBody",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            100,
        )
        .unwrap();

    let server = MockServer::start("tok_lost_resp").await;
    server.state.lock().unwrap().drop_next_push_response = true;

    let mut cfg = SyncClientConfig::new(server.base_url.clone());
    cfg.bearer_token = Some("tok_lost_resp".to_owned());
    let client = SyncHttpClient::new(cfg).unwrap();
    let push_cfg = OutboxPushConfig {
        batch_size: 10,
        base_backoff_ms: 0,
        max_backoff_ms: 0,
        max_attempts: None,
        prune_acked: false,
    };

    let first_push = push_outbox_once(&client, &storage, &push_cfg, 200)
        .await
        .unwrap();
    assert_eq!(first_push.retried_count, 1);
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .items
            .contains_key(&item.item.id)
    );
    let retried = storage.get_outbox_entry("m-lost-plain-1").unwrap().unwrap();
    assert_eq!(retried.status, OutboxStatus::Pending);
    assert_eq!(retried.attempt_count, 1);

    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &item.item.id,
        "LostRespTitle",
        Some("LostRespBody"),
    )
    .unwrap();
    let make_patch = || typica_model::ItemPatch {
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

    let blocked = storage.patch_item_for_vault_transition(
        &item.item.id,
        make_patch(),
        "owner",
        210,
        typica_storage::VaultTransitionOptions {
            vmk: &bundle.vmk,
            key_id: "vk_1",
            client_mutation_id: "m-vault-too-early",
            fallback_base_revision: None,
        },
    );
    assert!(matches!(
        blocked,
        Err(typica_storage::StorageError::Conflict(_))
    ));

    let reconcile_push = push_outbox_once(&client, &storage, &push_cfg, 220)
        .await
        .unwrap();
    assert_eq!(reconcile_push.applied_count, 1);
    assert!(matches!(
        reconcile_push.outcomes[0].kind,
        PushOutcomeKind::Applied { replayed: true, .. }
    ));

    let moved = storage
        .patch_item_for_vault_transition(
            &item.item.id,
            make_patch(),
            "owner",
            230,
            typica_storage::VaultTransitionOptions {
                vmk: &bundle.vmk,
                key_id: "vk_1",
                client_mutation_id: "m-vault-after-reconcile",
                fallback_base_revision: None,
            },
        )
        .unwrap();
    assert_eq!(moved.item.revision, 2);
    assert_eq!(
        storage
            .get_outbox_entry("m-vault-after-reconcile")
            .unwrap()
            .unwrap()
            .base_revision,
        Some(1)
    );

    let final_push = push_outbox_once(&client, &storage, &push_cfg, 240)
        .await
        .unwrap();
    assert_eq!(final_push.applied_count, 1);
    assert_eq!(final_push.conflict_count, 0);
    {
        let s = server.state.lock().unwrap();
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[&item.item.id].item.revision, 2);
        assert_eq!(
            s.items[&item.item.id].item.encryption_mode,
            EncryptionMode::E2eeV1
        );
    }
    server.shutdown();
}

#[tokio::test]
async fn deleted_outbox_entry_before_claim_is_not_transmitted() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("deleted-before-claim.db");
    let storage = Arc::new(Storage::open(&db_path).unwrap());
    let bundle = setup_vault_credentials("delete-claim-pass", KdfParams::interactive()).unwrap();
    let vault = storage
        .create_folder(
            typica_model::FolderCreate {
                id: Some("vault-del-claim".to_owned()),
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
    let item = storage
        .create_item(
            ItemCreate {
                id: Some("del-claim-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("NeverTransmitTitle".to_owned()),
                content_inline: Some("NeverTransmitBody".to_owned()),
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
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-plain-deleted".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": item.item.id,
                    "kind": "markdown",
                    "title": "NeverTransmitTitle",
                    "content_inline": "NeverTransmitBody",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            100,
        )
        .unwrap();
    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        &item.item.id,
        "NeverTransmitTitle",
        Some("NeverTransmitBody"),
    )
    .unwrap();
    storage
        .patch_item_for_vault_transition(
            &item.item.id,
            typica_model::ItemPatch {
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
            110,
            typica_storage::VaultTransitionOptions {
                vmk: &bundle.vmk,
                key_id: "vk_1",
                client_mutation_id: "m-vault-replacement",
                fallback_base_revision: None,
            },
        )
        .unwrap();

    let server = MockServer::start("tok_del_claim").await;
    server
        .state
        .lock()
        .unwrap()
        .folders
        .insert(vault.id.clone(), vault.clone());
    let mut cfg = SyncClientConfig::new(server.base_url.clone());
    cfg.bearer_token = Some("tok_del_claim".to_owned());
    let client = SyncHttpClient::new(cfg).unwrap();
    let rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 200)
        .await
        .unwrap();
    assert_eq!(rep.applied_count, 1);
    assert_eq!(rep.outcomes[0].client_mutation_id, "m-vault-replacement");
    let s = server.state.lock().unwrap();
    assert!(!s.applied_mutations.contains_key("m-plain-deleted"));
    let req_body = s
        .requests
        .iter()
        .find(|r| r.path == "/v1/sync/push")
        .map(|r| String::from_utf8_lossy(&r.body).to_string())
        .unwrap();
    assert!(!req_body.contains("NeverTransmitTitle"));
    assert!(!req_body.contains("NeverTransmitBody"));
    drop(s);
    server.shutdown();
}

#[tokio::test]
async fn batch_push_soft_delete_followed_by_restore_preserves_restored_item_without_item_payloads()
{
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("delete-then-restore-batch.db");
    let storage = Arc::new(Storage::open(&db_path).unwrap());

    let target = storage
        .create_item(
            ItemCreate {
                id: Some("link-target-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Target".to_owned()),
                content_inline: Some("Target body".to_owned()),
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
            90,
        )
        .unwrap();

    let item = storage
        .create_item(
            ItemCreate {
                id: Some("restore-seq-item".to_owned()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: None,
                title: Some("Original Title".to_owned()),
                content_inline: Some("Original Body".to_owned()),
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
    storage
        .set_item_links(
            &item.item.id,
            &[ItemLink {
                source_item_id: item.item.id.clone(),
                target_item_id: target.item.id.clone(),
                link_type: LinkType::Reference,
                context_snippet: Some("ref".to_owned()),
            }],
        )
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-seq-create".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: None,
                permanent: None,
                data: Some(json!({
                    "id": item.item.id,
                    "kind": "markdown",
                    "title": "Original Title",
                    "content_inline": "Original Body",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            100,
        )
        .unwrap();

    storage
        .delete_item(&item.item.id, false, "owner", 200)
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-seq-delete".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Delete,
                base_revision: Some(1),
                permanent: Some(false),
                data: None,
                payload: None,
            },
            200,
        )
        .unwrap();

    let restored = storage
        .restore_item_revision(&item.item.id, 1, "owner", 300)
        .unwrap();
    assert_eq!(restored.item.revision, 3);
    assert_eq!(restored.item.deleted_at, None);
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-seq-restore".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: Some(2),
                permanent: None,
                data: Some(json!({
                    "id": item.item.id,
                    "kind": "markdown",
                    "title": "Original Title",
                    "content_inline": "Original Body",
                    "encryption_mode": "none"
                })),
                payload: None,
            },
            300,
        )
        .unwrap();

    let server = MockServer::start("tok_restore_seq").await;
    server.state.lock().unwrap().omit_push_item_payloads = true;
    let mut cfg = SyncClientConfig::new(server.base_url.clone());
    cfg.bearer_token = Some("tok_restore_seq".to_owned());
    let client = SyncHttpClient::new(cfg).unwrap();

    let rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 400)
        .await
        .unwrap();
    assert_eq!(rep.applied_count, 3);
    assert_eq!(rep.conflict_count, 0);
    assert_eq!(rep.retried_count, 0);
    assert_eq!(rep.failed_count, 0);

    let after_batch = storage.get_item_detail(&item.item.id).unwrap().unwrap();
    assert_eq!(after_batch.item.deleted_at, None);
    assert_eq!(after_batch.item.revision, 3);
    assert_eq!(after_batch.item.title, "Original Title");
    assert_eq!(after_batch.outgoing_links.len(), 1);
    assert_eq!(after_batch.outgoing_links[0].target_item_id, target.item.id);

    storage
        .delete_item(&item.item.id, false, "owner", 500)
        .unwrap();
    storage
        .enqueue_outbox(
            &PushMutation {
                client_mutation_id: "m-seq-standalone-delete".to_owned(),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.item.id.clone()),
                op: SyncOp::Delete,
                base_revision: Some(3),
                permanent: Some(false),
                data: None,
                payload: None,
            },
            500,
        )
        .unwrap();

    let standalone_rep = push_outbox_once(&client, &storage, &OutboxPushConfig::default(), 600)
        .await
        .unwrap();
    assert_eq!(standalone_rep.applied_count, 1);
    assert_eq!(standalone_rep.conflict_count, 0);

    let after_delete = storage.get_item_detail(&item.item.id).unwrap().unwrap();
    assert_eq!(after_delete.item.deleted_at, Some(9_999));
    assert_eq!(after_delete.item.revision, 4);
    assert_eq!(after_delete.outgoing_links.len(), 1);
    assert_eq!(
        after_delete.outgoing_links[0].target_item_id,
        target.item.id
    );

    server.shutdown();
}

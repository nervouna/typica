use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};
use typica_linux_core::{
    AiIndexState, InMemoryKeyring, LinuxCoreError, LinuxItemCreate, LinuxWorkspaceState,
    SaveDraftOutcome, SearchMode, SecretKeyring,
};
use typica_model::{AiIndexStatus, ItemKind};
use typica_sync::{RemoteSearchMode, RemoteSearchRequest, SyncError};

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
    shutdown: Arc<Notify>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockServer {
    fn start<F, Fut>(handler: F) -> Self
    where
        F: Fn(RecordedRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = MockHttpResponse> + Send + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_ref = requests.clone();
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
                            let h = wrapped.clone();
                            tokio::spawn(async move {
                                let req = read_http_request(&mut stream).await;
                                req_store.lock().expect("requests lock").push(req.clone());
                                let resp = h(req).await;
                                let reason = match resp.status {
                                    200 => "OK",
                                    400 => "Bad Request",
                                    401 => "Unauthorized",
                                    403 => "Forbidden",
                                    404 => "Not Found",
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
            shutdown,
            handle: Some(handle),
        }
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

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> RecordedRequest {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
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
    RecordedRequest { method, path, body }
}

fn open_test_workspace() -> (TempDir, LinuxWorkspaceState) {
    let temp = TempDir::new().expect("temp dir");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let workspace = LinuxWorkspaceState::open_in_memory(temp.path().join("blobs"), keyring)
        .expect("open workspace");
    (temp, workspace)
}

#[test]
fn direct_apis_enforce_vault_e2ee_and_app_lock_isolation() {
    let (_temp, mut ws) = open_test_workspace();
    ws.setup_vault("vault-passphrase-123").expect("setup vault");

    let plain_folder = ws
        .create_folder("Public Notes", None, false)
        .expect("create plain folder");
    let vault_root = ws
        .create_folder("Vault Root", None, true)
        .expect("create vault root");
    let vault_child = ws
        .create_folder("Vault Nested", Some(vault_root.id.clone()), false)
        .expect("create vault child");

    let plain_target = ws
        .create_item(LinuxItemCreate {
            title: "Alpha Reference".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Target body".to_string()),
            folder_id: Some(plain_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create plain target");

    let plain_source = ws
        .create_item(LinuxItemCreate {
            title: "Alpha Source".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Links to [[Alpha Reference]] and [[Vault Note]]".to_string()),
            folder_id: Some(plain_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create plain source");

    let vault_item = ws
        .create_item(LinuxItemCreate {
            title: "Vault Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Secret body [[Alpha Reference]]".to_string()),
            folder_id: Some(vault_root.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("create vault item");

    let nested_vault_item = ws
        .create_item(LinuxItemCreate {
            title: "Nested Vault Plaintext Flag".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Inside nested vault folder".to_string()),
            folder_id: Some(vault_child.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create nested vault item");

    let e2ee_in_plain_folder = ws
        .create_item(LinuxItemCreate {
            title: "Encrypted In Public Folder".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Encrypted content".to_string()),
            folder_id: Some(plain_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("create e2ee item in plain folder");

    let plain_id = plain_source.item.id.clone();
    let target_id = plain_target.item.id.clone();
    let vault_id = vault_item.item.id.clone();
    let nested_id = nested_vault_item.item.id.clone();
    let e2ee_id = e2ee_in_plain_folder.item.id.clone();
    let vault_root_id = vault_root.id.clone();
    let vault_child_id = vault_child.id.clone();
    let plain_folder_id = plain_folder.id.clone();

    let server_plain_id = plain_id.clone();
    let server_target_id = target_id.clone();
    let server_vault_id = vault_id.clone();
    let server_nested_id = nested_id.clone();
    let server_e2ee_id = e2ee_id.clone();
    let server_vault_folder_id = vault_root_id.clone();
    let server_plain_folder_id = plain_folder_id.clone();

    let server = MockServer::start(move |req| {
        let p_id = server_plain_id.clone();
        let t_id = server_target_id.clone();
        let v_id = server_vault_id.clone();
        let n_id = server_nested_id.clone();
        let e_id = server_e2ee_id.clone();
        let vf_id = server_vault_folder_id.clone();
        let pf_id = server_plain_folder_id.clone();
        async move {
            match (req.method.as_str(), req.path.as_str()) {
                ("POST", "/v1/search") => MockHttpResponse::json(
                    200,
                    json!({
                        "query": "alpha",
                        "mode_requested": "hybrid",
                        "mode_used": "hybrid",
                        "degraded": false,
                        "total": 4,
                        "limit": 20,
                        "offset": 0,
                        "results": [
                            {
                                "item_id": p_id,
                                "title": "Alpha Source",
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "folder_id": pf_id,
                                "snippet": "remote alpha snippet",
                                "score": 0.9,
                                "fts_rank": 1,
                                "vector_rank": 2,
                                "tags": []
                            },
                            {
                                "item_id": v_id,
                                "title": "Vault Leak",
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "folder_id": vf_id,
                                "snippet": "should be stripped",
                                "score": 0.8
                            },
                            {
                                "item_id": n_id,
                                "title": "Nested Vault Leak",
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "snippet": "should be stripped",
                                "score": 0.7
                            },
                            {
                                "item_id": e_id,
                                "title": "E2EE Leak",
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "folder_id": pf_id,
                                "snippet": "should be stripped",
                                "score": 0.6
                            }
                        ]
                    })
                    .to_string(),
                ),
                ("GET", "/v1/graph") => MockHttpResponse::json(
                    200,
                    json!({
                        "nodes": [
                            { "id": p_id, "title": "Alpha Source", "kind": "markdown", "folder_id": pf_id, "pinned": false, "updated_at": 100, "from_vault": false },
                            { "id": t_id, "title": "Alpha Reference", "kind": "markdown", "folder_id": pf_id, "pinned": false, "updated_at": 100, "from_vault": false },
                            { "id": v_id, "title": "Vault Flagged", "kind": "markdown", "folder_id": vf_id, "pinned": false, "updated_at": 100, "from_vault": true },
                            { "id": n_id, "title": "Nested Unflagged", "kind": "markdown", "pinned": false, "updated_at": 100, "from_vault": false },
                            { "id": e_id, "title": "E2EE Unflagged", "kind": "markdown", "folder_id": pf_id, "pinned": false, "updated_at": 100, "from_vault": false }
                        ],
                        "edges": [
                            { "source": p_id, "target": t_id, "link_type": "reference" },
                            { "source": p_id, "target": n_id, "link_type": "reference" },
                            { "source": v_id, "target": t_id, "link_type": "reference" }
                        ]
                    })
                    .to_string(),
                ),
                ("GET", p) if p.starts_with("/v1/ai/reindex/") => MockHttpResponse::json(
                    200,
                    json!({
                        "item_id": p_id,
                        "ai_index_status": "indexed",
                        "ai_enabled": true,
                        "policy_reason": null,
                        "revision": 3,
                        "updated_at": 200
                    })
                    .to_string(),
                ),
                ("POST", p) if p.starts_with("/v1/ai/reindex/") => MockHttpResponse::json(
                    200,
                    json!({
                        "item_id": p_id,
                        "queued": true,
                        "ai_index_status": "pending",
                        "reason": null
                    })
                    .to_string(),
                ),
                _ => MockHttpResponse::json(404, json!({ "error": "not found" }).to_string()),
            }
        }
    });

    ws.configure_sync(&server.base_url, Some("test-token".to_string()))
        .expect("configure sync");

    assert!(
        ws.is_item_id_vault_isolated(&vault_id)
            .expect("vault check")
    );
    assert!(
        ws.is_item_id_vault_isolated(&nested_id)
            .expect("nested vault check")
    );
    assert!(ws.is_item_id_vault_isolated(&e2ee_id).expect("e2ee check"));
    assert!(
        !ws.is_item_id_vault_isolated(&plain_id)
            .expect("plain check")
    );

    for isolated_id in [&vault_id, &nested_id, &e2ee_id] {
        let status_err = ws
            .get_ai_index_status(isolated_id)
            .expect_err("vault status must fail locally");
        assert!(matches!(
            status_err,
            LinuxCoreError::Sync(SyncError::VaultForbidden(_))
        ));
        let reindex_err = ws
            .trigger_ai_reindex(isolated_id)
            .expect_err("vault reindex must fail locally");
        assert!(matches!(
            reindex_err,
            LinuxCoreError::Sync(SyncError::VaultForbidden(_))
        ));
    }
    assert!(
        server.requests().is_empty(),
        "vault AI calls must never issue HTTP requests"
    );

    let vault_graph_err = ws
        .fetch_remote_graph(Some(&vault_root_id))
        .expect_err("remote graph for vault root must reject");
    assert!(matches!(
        vault_graph_err,
        LinuxCoreError::Sync(SyncError::VaultForbidden(_))
    ));
    let nested_graph_err = ws
        .fetch_remote_graph(Some(&vault_child_id))
        .expect_err("remote graph for nested vault folder must reject");
    assert!(matches!(
        nested_graph_err,
        LinuxCoreError::Sync(SyncError::VaultForbidden(_))
    ));
    let vault_search_err = ws
        .remote_search(&RemoteSearchRequest {
            query: "alpha".to_string(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: Some(vault_child_id.clone()),
            kind: None,
            tags: Vec::new(),
            limit: 20,
            offset: 0,
        })
        .expect_err("remote search in vault folder must reject");
    assert!(matches!(
        vault_search_err,
        LinuxCoreError::Sync(SyncError::VaultForbidden(_))
    ));
    assert!(
        server.requests().is_empty(),
        "vault folder remote graph/search must never issue HTTP requests"
    );

    let remote_search_resp = ws
        .remote_search(&RemoteSearchRequest {
            query: "alpha".to_string(),
            mode: RemoteSearchMode::Hybrid,
            folder_id: None,
            kind: None,
            tags: Vec::new(),
            limit: 20,
            offset: 0,
        })
        .expect("remote search");
    assert_eq!(remote_search_resp.results.len(), 1);
    assert_eq!(remote_search_resp.results[0].item_id, plain_id);

    let remote_graph = ws.fetch_remote_graph(None).expect("fetch remote graph");
    let node_ids: Vec<&str> = remote_graph.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(node_ids.len(), 2);
    assert!(node_ids.contains(&plain_id.as_str()));
    assert!(node_ids.contains(&target_id.as_str()));
    assert_eq!(remote_graph.edges.len(), 1);

    let plain_status = ws.get_ai_index_status(&plain_id).expect("plain AI status");
    assert_eq!(plain_status.ai_index_status, AiIndexStatus::Indexed);

    let status_runner = ws
        .prepare_get_ai_index_status(&plain_id)
        .expect("prepare AI status");
    let async_status = ws
        .tokio_handle()
        .block_on(status_runner.run())
        .expect("async AI status");
    assert_eq!(async_status.ai_index_status, AiIndexStatus::Indexed);

    let reindex_resp = ws.trigger_ai_reindex(&plain_id).expect("plain AI reindex");
    assert!(reindex_resp.queued);
    assert_eq!(reindex_resp.ai_index_status, AiIndexStatus::Pending);

    ws.set_local_pin("2468").expect("set pin");
    ws.lock_app().expect("lock app");
    assert!(ws.query_graph(None, false).is_err());
    assert!(ws.fetch_remote_graph(None).is_err());
    assert!(ws.get_ai_index_status(&plain_id).is_err());
    assert!(ws.trigger_ai_reindex(&plain_id).is_err());
}

#[test]
fn search_mode_fallback_ranks_and_overlapping_ticket_isolation() {
    let (_temp, mut ws) = open_test_workspace();
    ws.setup_vault("vault-passphrase-123").expect("setup vault");
    let vault_folder = ws
        .create_folder("Secret Vault", None, true)
        .expect("create vault folder");

    ws.create_item(LinuxItemCreate {
        title: "Alpha Architecture".to_string(),
        kind: ItemKind::Markdown,
        content_inline: Some("alpha local fts content".to_string()),
        folder_id: None,
        pinned: false,
        tag_names: Vec::new(),
        encrypt: false,
    })
    .expect("create alpha");

    let beta_item = ws
        .create_item(LinuxItemCreate {
            title: "Beta Graph".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("beta local fts content".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create beta");

    ws.create_item(LinuxItemCreate {
        title: "Vault Alpha".to_string(),
        kind: ItemKind::Markdown,
        content_inline: Some("alpha secret inside vault".to_string()),
        folder_id: Some(vault_folder.id.clone()),
        pinned: false,
        tag_names: Vec::new(),
        encrypt: true,
    })
    .expect("create vault item");

    let offline_hybrid = ws
        .search_with_mode("alpha", SearchMode::Hybrid, None, None, 50, 0)
        .expect("offline hybrid fallback");
    assert!(offline_hybrid.degraded_fallback);
    assert!(offline_hybrid.notice.is_some());
    assert_eq!(offline_hybrid.hits.len(), 2);
    assert!(ws.search_state().error_message.is_none());

    ws.lock_vault().expect("lock vault");
    let offline_locked = ws
        .search_with_mode("alpha", SearchMode::Hybrid, None, None, 50, 0)
        .expect("offline hybrid with locked vault");
    assert!(offline_locked.degraded_fallback);
    assert_eq!(offline_locked.hits.len(), 1);
    assert_eq!(offline_locked.hits[0].title, "Alpha Architecture");
    ws.unlock_vault("vault-passphrase-123")
        .expect("unlock vault");

    type SearchGateQueue = Arc<Mutex<VecDeque<oneshot::Receiver<()>>>>;
    let gates: SearchGateQueue = Arc::new(Mutex::new(VecDeque::new()));
    let gates_srv = gates.clone();
    let fail_next = Arc::new(Mutex::new(false));
    let fail_next_srv = fail_next.clone();
    let beta_id = beta_item.item.id.clone();

    let server = MockServer::start(move |req| {
        let gates_ref = gates_srv.clone();
        let fail_ref = fail_next_srv.clone();
        let bid = beta_id.clone();
        async move {
            if req.path == "/v1/search" {
                let parsed: serde_json::Value = serde_json::from_str(&req.body).unwrap_or_default();
                let q = parsed["query"].as_str().unwrap_or("");
                if q == "slow-alpha" {
                    let maybe_rx = gates_ref.lock().expect("gates lock").pop_front();
                    if let Some(rx) = maybe_rx {
                        let _ = rx.await;
                    }
                }
                if *fail_ref.lock().expect("fail lock") {
                    return MockHttpResponse::json(
                        503,
                        json!({ "error": "vector down" }).to_string(),
                    );
                }
                if q == "slow-alpha" {
                    return MockHttpResponse::json(
                        200,
                        json!({
                            "query": q,
                            "mode_requested": "hybrid",
                            "mode_used": "fts5",
                            "degraded": true,
                            "total": 1,
                            "limit": 50,
                            "offset": 0,
                            "results": [{
                                "item_id": "remote-alpha-id",
                                "title": "Slow Alpha Hit",
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "snippet": "stale alpha",
                                "score": 0.4,
                                "fts_rank": 3
                            }]
                        })
                        .to_string(),
                    );
                }
                return MockHttpResponse::json(
                    200,
                    json!({
                        "query": q,
                        "mode_requested": "hybrid",
                        "mode_used": "hybrid",
                        "degraded": false,
                        "total": 1,
                        "limit": 50,
                        "offset": 0,
                        "results": [{
                            "item_id": bid,
                            "title": "Beta Graph",
                            "kind": "markdown",
                            "mime_type": "text/markdown",
                            "snippet": "fast beta",
                            "score": 0.95,
                            "fts_rank": 1,
                            "vector_rank": 2
                        }]
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}".to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");

    let reqs_before_vault_search = server.requests().len();
    let vault_hybrid = ws
        .search_with_mode(
            "alpha",
            SearchMode::Hybrid,
            None,
            Some(&vault_folder.id),
            50,
            0,
        )
        .expect("vault folder hybrid falls back locally");
    assert!(vault_hybrid.degraded_fallback);
    assert_eq!(vault_hybrid.hits.len(), 1);
    assert_eq!(vault_hybrid.hits[0].title, "Vault Alpha");
    assert_eq!(
        server.requests().len(),
        reqs_before_vault_search,
        "vault folder search must not send query to server"
    );

    let (tx1, rx1) = oneshot::channel::<()>();
    gates.lock().expect("gates").push_back(rx1);

    let r1 = ws
        .begin_search("slow-alpha", SearchMode::Hybrid, None, None, 50, 0)
        .expect("begin slow search");
    let t1 = r1.ticket().clone();
    let handle1 = ws.tokio_handle().spawn(r1.run());

    let r2 = ws
        .begin_search("beta", SearchMode::Hybrid, None, None, 50, 0)
        .expect("begin fast search");
    let t2 = r2.ticket().clone();
    let res2 = ws.tokio_handle().block_on(r2.run());
    assert!(ws.finish_search(&t2, res2));
    assert_eq!(ws.search_state().hits.len(), 1);
    assert_eq!(
        ws.search_state().hits[0].rank_badge().as_deref(),
        Some("F#1 · V#2")
    );

    let _ = tx1.send(());
    let res1 = ws.tokio_handle().block_on(handle1).expect("join handle1");
    assert!(
        !ws.finish_search(&t1, res1),
        "stale search ticket must be ignored"
    );
    assert_eq!(ws.search_state().hits[0].title, "Beta Graph");

    *fail_next.lock().expect("fail") = true;
    ws.lock_vault().expect("lock vault before 503 fallback");
    let err_fallback = ws
        .search_with_mode("alpha", SearchMode::Semantic, None, None, 50, 0)
        .expect("503 falls back cleanly to local FTS5");
    assert!(err_fallback.degraded_fallback);
    assert_eq!(err_fallback.hits.len(), 1);
    assert_eq!(err_fallback.hits[0].title, "Alpha Architecture");
    ws.unlock_vault("vault-passphrase-123")
        .expect("unlock vault after 503 fallback");

    *fail_next.lock().expect("fail") = false;
    let r_switch = ws
        .begin_search("beta", SearchMode::Hybrid, None, None, 50, 0)
        .expect("begin before endpoint switch");
    let t_switch = r_switch.ticket().clone();
    let res_switch = ws.tokio_handle().block_on(r_switch.run());
    ws.configure_sync("https://other.example.com", Some("tok2".to_string()))
        .expect("switch endpoint");
    assert!(
        !ws.finish_search(&t_switch, res_switch),
        "search ticket from prior endpoint must be ignored"
    );
}

#[test]
fn graph_vault_isolation_remote_fallback_and_node_resolution() {
    let (_temp, mut ws) = open_test_workspace();
    ws.setup_vault("vault-passphrase-123").expect("setup vault");
    let plain_folder = ws
        .create_folder("Plain", None, false)
        .expect("plain folder");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");

    let target = ws
        .create_item(LinuxItemCreate {
            title: "Target Node".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Target".to_string()),
            folder_id: Some(plain_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("target node");

    let current = ws
        .create_item(LinuxItemCreate {
            title: "Current Editor Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Links to [[Target Node]]".to_string()),
            folder_id: Some(plain_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("current note");

    let vault_node = ws
        .create_item(LinuxItemCreate {
            title: "Vault Secret Node".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Encrypted link [[Target Node]]".to_string()),
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: true,
        })
        .expect("vault node");

    let local_with_vault = ws
        .load_graph(None, true, false)
        .expect("load local graph with vault");
    assert!(
        local_with_vault
            .nodes
            .iter()
            .any(|n| n.id == vault_node.item.id)
    );
    assert!(ws.graph_state().includes_vault);

    ws.lock_vault().expect("lock vault");
    assert!(
        !ws.graph_state()
            .snapshot
            .nodes
            .iter()
            .any(|n| n.id == vault_node.item.id || n.from_vault),
        "lock_vault must immediately strip vault nodes from active graph state"
    );
    assert!(!ws.graph_state().includes_vault);

    ws.unlock_vault("vault-passphrase-123")
        .expect("unlock vault");
    let inflight_graph = ws
        .begin_graph_load(None, true, false)
        .expect("begin graph with vault");
    let inflight_ticket = inflight_graph.ticket().clone();
    let inflight_outcome = ws.tokio_handle().block_on(inflight_graph.run());
    ws.lock_vault().expect("lock vault while graph in flight");
    assert!(
        !ws.finish_graph_load(&inflight_ticket, inflight_outcome),
        "graph load invalidated by lock_vault must not publish vault nodes"
    );
    assert!(
        !ws.graph_state()
            .snapshot
            .nodes
            .iter()
            .any(|n| n.id == vault_node.item.id || n.from_vault)
    );

    ws.select_item(Some(&current.item.id))
        .expect("select current editor note");
    ws.layout_mut().draft.content_draft = "Unsaved local editor changes".to_string();
    assert!(ws.layout().draft.is_dirty());

    let unconfigured_err = ws
        .resolve_graph_item_sync("remote-only-1")
        .expect_err("unconfigured resolve must fail");
    assert!(ws.graph_state().error_message.is_some());
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(current.item.id.as_str()),
        "failed node resolution must never clear current selected item"
    );
    assert_eq!(
        ws.layout().draft.content_draft,
        "Unsaved local editor changes",
        "failed node resolution must never clear editor draft"
    );
    let _ = unconfigured_err;

    #[derive(Default)]
    struct GraphSyncMock {
        fail_graph: bool,
        fail_pull: bool,
        include_remote_item: bool,
    }

    let mock_state = Arc::new(Mutex::new(GraphSyncMock {
        fail_graph: true,
        fail_pull: true,
        include_remote_item: false,
    }));
    let mock_srv = mock_state.clone();
    let remote_id = "remote-only-node-42".to_string();
    let remote_id_srv = remote_id.clone();

    let server = MockServer::start(move |req| {
        let st = mock_srv.clone();
        let rid = remote_id_srv.clone();
        async move {
            let guard = st.lock().expect("mock state");
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/v1/graph") => {
                    if guard.fail_graph {
                        MockHttpResponse::json(503, json!({ "error": "graph offline" }).to_string())
                    } else {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "nodes": [
                                    {
                                        "id": rid,
                                        "title": "Remote Only Note",
                                        "kind": "markdown",
                                        "pinned": false,
                                        "updated_at": 500,
                                        "from_vault": false
                                    }
                                ],
                                "edges": []
                            })
                            .to_string(),
                        )
                    }
                }
                ("GET", "/v1/sync/delta") => {
                    if guard.fail_pull {
                        MockHttpResponse::json(503, json!({ "error": "sync offline" }).to_string())
                    } else if !guard.include_remote_item {
                        MockHttpResponse::json(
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
                        )
                    } else {
                        MockHttpResponse::json(
                            200,
                            json!({
                                "since_seq": 0,
                                "latest_seq": 2,
                                "has_more": false,
                                "entries": [{
                                    "seq": 2,
                                    "entity_type": "item",
                                    "entity_id": rid,
                                    "op": "upsert",
                                    "payload": null,
                                    "created_at": 2000
                                }],
                                "entities": {
                                    "items": [{
                                        "id": rid,
                                        "kind": "markdown",
                                        "mime_type": "text/markdown",
                                        "title": "Remote Only Note",
                                        "content_inline": "Pulled remote body",
                                        "blob_sha256": null,
                                        "folder_id": null,
                                        "encryption_mode": "none",
                                        "encryption_meta": null,
                                        "ai_index_status": "indexed",
                                        "byte_size": 18,
                                        "metadata": {},
                                        "pinned": false,
                                        "revision": 1,
                                        "created_at": 2000,
                                        "updated_at": 2000,
                                        "deleted_at": null,
                                        "tags": [],
                                        "backlinks": [],
                                        "outgoing_links": []
                                    }],
                                    "folders": [],
                                    "tags": [],
                                    "config": []
                                }
                            })
                            .to_string(),
                        )
                    }
                }
                _ => MockHttpResponse::json(404, "{}".to_string()),
            }
        }
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");

    let fallback_graph = ws
        .load_graph(None, false, true)
        .expect("remote failure falls back to local graph");
    assert!(!ws.graph_state().is_remote);
    assert!(ws.graph_state().degraded_fallback);
    assert!(!ws.graph_state().includes_vault);
    assert!(fallback_graph.nodes.iter().any(|n| n.id == current.item.id));
    assert!(fallback_graph.nodes.iter().any(|n| n.id == target.item.id));

    ws.resolve_graph_item_sync(&remote_id)
        .expect_err("sync 503 fails gracefully");
    assert!(ws.graph_state().error_message.is_some());
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(current.item.id.as_str())
    );
    assert_eq!(
        ws.layout().draft.content_draft,
        "Unsaved local editor changes"
    );

    mock_state.lock().expect("mock").fail_pull = false;
    ws.resolve_graph_item_sync(&remote_id)
        .expect_err("missing remote item after pull keeps current editor");
    assert!(ws.graph_state().error_message.is_some());
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(current.item.id.as_str())
    );

    mock_state.lock().expect("mock").include_remote_item = true;
    let resolve_cancelled = ws
        .begin_resolve_graph_item(&remote_id)
        .expect("begin cancelable resolve");
    let cancel_ticket = resolve_cancelled.ticket().clone();
    let cancel_res = ws.tokio_handle().block_on(resolve_cancelled.run());
    ws.cancel_graph_resolve();
    assert!(
        !ws.finish_resolve_graph_item(&cancel_ticket, cancel_res)
            .expect("cancelled resolve returns false")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(current.item.id.as_str())
    );

    let detail = ws
        .resolve_graph_item_sync(&remote_id)
        .expect("remote-only item resolves cleanly");
    assert_eq!(detail.item.id, remote_id);
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(remote_id.as_str())
    );
    assert_eq!(ws.layout().draft.content_draft, "Pulled remote body");
    assert!(ws.graph_state().error_message.is_none());
}

#[test]
fn ai_index_independent_status_vs_reindex_generations_and_resets() {
    let (_temp, mut ws) = open_test_workspace();
    let note_a = ws
        .create_item(LinuxItemCreate {
            title: "Note A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create note A");
    let note_b = ws
        .create_item(LinuxItemCreate {
            title: "Note B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create note B");

    let status_gates: Arc<Mutex<VecDeque<oneshot::Receiver<()>>>> =
        Arc::new(Mutex::new(VecDeque::new()));
    let reindex_gates: Arc<Mutex<VecDeque<oneshot::Receiver<()>>>> =
        Arc::new(Mutex::new(VecDeque::new()));
    let status_gates_srv = status_gates.clone();
    let reindex_gates_srv = reindex_gates.clone();

    let server_status_payload = Arc::new(Mutex::new(("indexed".to_string(), 2u64, None::<String>)));
    let payload_srv = server_status_payload.clone();

    let server = MockServer::start(move |req| {
        let sg = status_gates_srv.clone();
        let rg = reindex_gates_srv.clone();
        let st = payload_srv.clone();
        async move {
            let item_id = req.path.trim_start_matches("/v1/ai/reindex/").to_string();
            if req.method == "GET" && req.path.starts_with("/v1/ai/reindex/") {
                let maybe_rx = sg.lock().expect("sg").pop_front();
                if let Some(rx) = maybe_rx {
                    let _ = rx.await;
                }
                let (status_str, rev, reason) = st.lock().expect("st").clone();
                return MockHttpResponse::json(
                    200,
                    json!({
                        "item_id": item_id,
                        "ai_index_status": status_str,
                        "ai_enabled": true,
                        "policy_reason": reason,
                        "revision": rev,
                        "updated_at": 1000
                    })
                    .to_string(),
                );
            }
            if req.method == "POST" && req.path.starts_with("/v1/ai/reindex/") {
                let maybe_rx = rg.lock().expect("rg").pop_front();
                if let Some(rx) = maybe_rx {
                    let _ = rx.await;
                }
                return MockHttpResponse::json(
                    200,
                    json!({
                        "item_id": item_id,
                        "queued": true,
                        "ai_index_status": "pending",
                        "reason": null
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}".to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");
    ws.select_item(Some(&note_a.item.id))
        .expect("select note A");

    let initial = ws
        .refresh_ai_status_sync(&note_a.item.id)
        .expect("initial AI status");
    assert_eq!(initial.ai_index_status, AiIndexStatus::Indexed);

    let (s_before_tx, s_before_rx) = oneshot::channel::<()>();
    status_gates.lock().expect("sg").push_back(s_before_rx);
    let s_before_runner = ws
        .begin_refresh_ai_status(&note_a.item.id)
        .expect("start s_before");
    let s_before_ticket = s_before_runner.ticket().clone();
    let s_before_handle = ws.tokio_handle().spawn(s_before_runner.run());

    let (r_tx, r_rx) = oneshot::channel::<()>();
    reindex_gates.lock().expect("rg").push_back(r_rx);
    let r_runner = ws
        .begin_trigger_ai_reindex(&note_a.item.id)
        .expect("start reindex");
    let r_ticket = r_runner.ticket().clone();
    let r_handle = ws.tokio_handle().spawn(r_runner.run());
    assert!(ws.ai_state().is_reindexing);

    let (s_during_tx, s_during_rx) = oneshot::channel::<()>();
    status_gates.lock().expect("sg").push_back(s_during_rx);
    let s_during_runner = ws
        .begin_refresh_ai_status(&note_a.item.id)
        .expect("status refresh during active reindex");
    let s_during_ticket = s_during_runner.ticket().clone();
    let s_during_handle = ws.tokio_handle().spawn(s_during_runner.run());
    assert!(
        ws.ai_state().is_reindexing,
        "status refresh must NOT reset is_reindexing for an in-flight reindex"
    );

    ws.select_item(Some(&note_a.item.id))
        .expect("re-selecting same item preserves active reindex");
    assert!(ws.ai_state().is_reindexing);

    let _ = r_tx.send(());
    let r_res = ws.tokio_handle().block_on(r_handle).expect("join r_handle");
    assert!(ws.finish_trigger_ai_reindex(&r_ticket, r_res));
    assert!(!ws.ai_state().is_reindexing);
    assert_eq!(
        ws.ai_state().status.as_ref().map(|s| s.ai_index_status),
        Some(AiIndexStatus::Pending)
    );
    assert_eq!(
        ws.ai_state().status_message.as_deref(),
        Some("Reindex queued.")
    );

    let _ = s_before_tx.send(());
    let s_before_res = ws
        .tokio_handle()
        .block_on(s_before_handle)
        .expect("join s_before");
    assert!(
        !ws.finish_refresh_ai_status(&s_before_ticket, s_before_res),
        "status started BEFORE reindex must be rejected after reindex completes"
    );

    let _ = s_during_tx.send(());
    let s_during_res = ws
        .tokio_handle()
        .block_on(s_during_handle)
        .expect("join s_during");
    assert!(
        !ws.finish_refresh_ai_status(&s_during_ticket, s_during_res),
        "status started DURING reindex must be rejected if reindex completed first"
    );
    assert_eq!(
        ws.ai_state().status.as_ref().map(|s| s.ai_index_status),
        Some(AiIndexStatus::Pending)
    );
    assert_eq!(
        ws.ai_state().status_message.as_deref(),
        Some("Reindex queued.")
    );

    let stale_status_runner = ws
        .begin_refresh_ai_status(&note_a.item.id)
        .expect("start status on note A before item switch");
    let stale_ticket = stale_status_runner.ticket().clone();
    let stale_res = ws.tokio_handle().block_on(stale_status_runner.run());
    ws.select_item(Some(&note_b.item.id))
        .expect("switch to note B");
    assert!(ws.ai_state().status.is_none());
    assert!(
        !ws.finish_refresh_ai_status(&stale_ticket, stale_res),
        "ticket for note A must be ignored after switching to note B"
    );

    ws.set_local_pin("1234").expect("set pin");
    let before_lock_runner = ws
        .begin_refresh_ai_status(&note_b.item.id)
        .expect("start status before lock");
    let before_lock_ticket = before_lock_runner.ticket().clone();
    let before_lock_res = ws.tokio_handle().block_on(before_lock_runner.run());
    ws.lock_app().expect("lock app");
    assert!(!ws.finish_refresh_ai_status(&before_lock_ticket, before_lock_res));
    ws.unlock_app_with_pin("1234").expect("unlock app");

    let before_logout_runner = ws
        .begin_trigger_ai_reindex(&note_b.item.id)
        .expect("start reindex before logout");
    let before_logout_ticket = before_logout_runner.ticket().clone();
    let before_logout_res = ws.tokio_handle().block_on(before_logout_runner.run());
    ws.logout_sync().expect("logout");
    assert!(ws.ai_state().status.is_none());
    assert!(!ws.ai_state().is_reindexing);
    assert!(!ws.finish_trigger_ai_reindex(&before_logout_ticket, before_logout_res));
}

#[test]
fn filter_change_invalidates_inflight_and_cached_search_scope() {
    let (_temp, mut ws) = open_test_workspace();
    let folder_a = ws
        .create_folder("Folder A", None, false)
        .expect("create folder A");
    let folder_b = ws
        .create_folder("Folder B", None, false)
        .expect("create folder B");

    let item_a = ws
        .create_item(LinuxItemCreate {
            title: "Shared Query Note A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha inside folder A".to_string()),
            folder_id: Some(folder_a.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create item A");

    let item_b = ws
        .create_item(LinuxItemCreate {
            title: "Shared Query Note B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("alpha inside folder B".to_string()),
            folder_id: Some(folder_b.id.clone()),
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create item B");

    let gates: Arc<Mutex<VecDeque<oneshot::Receiver<()>>>> = Arc::new(Mutex::new(VecDeque::new()));
    let gates_srv = gates.clone();
    let a_id = item_a.item.id.clone();
    let b_id = item_b.item.id.clone();
    let fa_id = folder_a.id.clone();
    let fb_id = folder_b.id.clone();

    let server = MockServer::start(move |req| {
        let gates_ref = gates_srv.clone();
        let aid = a_id.clone();
        let bid = b_id.clone();
        let faid = fa_id.clone();
        let fbid = fb_id.clone();
        async move {
            if req.path == "/v1/search" {
                let maybe_rx = gates_ref.lock().expect("gates").pop_front();
                if let Some(rx) = maybe_rx {
                    let _ = rx.await;
                }
                let parsed: serde_json::Value = serde_json::from_str(&req.body).unwrap_or_default();
                let folder = parsed["folder_id"].as_str();
                let (hit_id, title, hit_folder) = if folder == Some(fbid.as_str()) {
                    (bid, "Shared Query Note B", Some(fbid))
                } else {
                    (aid, "Shared Query Note A", Some(faid))
                };
                return MockHttpResponse::json(
                    200,
                    json!({
                        "query": "alpha",
                        "mode_requested": "hybrid",
                        "mode_used": "hybrid",
                        "degraded": false,
                        "total": 1,
                        "limit": 100,
                        "offset": 0,
                        "results": [{
                            "item_id": hit_id,
                            "title": title,
                            "kind": "markdown",
                            "mime_type": "text/markdown",
                            "folder_id": hit_folder,
                            "snippet": "alpha snippet",
                            "score": 0.9
                        }]
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}".to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");
    ws.select_folder(Some(folder_a.id.clone()))
        .expect("select folder A");

    let initial = ws
        .search_with_mode(
            "alpha",
            SearchMode::Hybrid,
            None,
            Some(&folder_a.id),
            100,
            0,
        )
        .expect("search in folder A");
    assert_eq!(initial.hits.len(), 1);
    assert_eq!(initial.hits[0].item_id, item_a.item.id);
    assert!(
        ws.search_state()
            .matches_active_results("alpha", None, Some(&folder_a.id))
    );
    assert!(
        !ws.search_state()
            .matches_active_results("alpha", None, Some(&folder_b.id))
    );

    let (tx_inflight, rx_inflight) = oneshot::channel::<()>();
    gates.lock().expect("gates").push_back(rx_inflight);
    let inflight_runner = ws
        .begin_search(
            "alpha",
            SearchMode::Hybrid,
            None,
            Some(&folder_a.id),
            100,
            0,
        )
        .expect("begin search in folder A");
    let inflight_ticket = inflight_runner.ticket().clone();
    let inflight_handle = ws.tokio_handle().spawn(inflight_runner.run());

    ws.select_folder(Some(folder_b.id.clone()))
        .expect("switch to folder B");
    assert!(!ws.search_state().is_searching);
    assert!(ws.search_state().hits.is_empty());
    assert!(ws.search_state().folder_id.is_none());

    let _ = tx_inflight.send(());
    let inflight_res = ws
        .tokio_handle()
        .block_on(inflight_handle)
        .expect("join inflight");
    assert!(
        !ws.finish_search(&inflight_ticket, inflight_res),
        "in-flight search from folder A must be rejected after folder switch"
    );

    let after_switch = ws
        .search_with_mode(
            "alpha",
            SearchMode::Hybrid,
            None,
            Some(&folder_b.id),
            100,
            0,
        )
        .expect("search in folder B");
    assert_eq!(after_switch.hits.len(), 1);
    assert_eq!(after_switch.hits[0].item_id, item_b.item.id);
    assert!(
        ws.search_state()
            .matches_active_results("alpha", None, Some(&folder_b.id))
    );

    ws.set_kind_filter(Some(ItemKind::Plaintext))
        .expect("change kind filter");
    assert!(ws.search_state().hits.is_empty());
    assert!(!ws.search_state().matches_active_results(
        "alpha",
        Some(ItemKind::Plaintext),
        Some(&folder_b.id)
    ));
}

#[test]
fn selecting_local_item_cancels_inflight_remote_resolve() {
    let (_temp, mut ws) = open_test_workspace();
    let local_a = ws
        .create_item(LinuxItemCreate {
            title: "Local A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body A".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create local A");
    let local_b = ws
        .create_item(LinuxItemCreate {
            title: "Local B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body B".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create local B");

    let remote_id = "remote-only-pending-99".to_string();
    let remote_id_srv = remote_id.clone();
    let pull_gates: Arc<Mutex<VecDeque<oneshot::Receiver<()>>>> =
        Arc::new(Mutex::new(VecDeque::new()));
    let pull_gates_srv = pull_gates.clone();

    let server = MockServer::start(move |req| {
        let rid = remote_id_srv.clone();
        let gates_ref = pull_gates_srv.clone();
        async move {
            if req.method == "GET" && req.path == "/v1/sync/delta" {
                let maybe_rx = gates_ref.lock().expect("gates").pop_front();
                if let Some(rx) = maybe_rx {
                    let _ = rx.await;
                }
                return MockHttpResponse::json(
                    200,
                    json!({
                        "since_seq": 0,
                        "latest_seq": 1,
                        "has_more": false,
                        "entries": [{
                            "seq": 1,
                            "entity_type": "item",
                            "entity_id": rid,
                            "op": "upsert",
                            "payload": null,
                            "created_at": 1500
                        }],
                        "entities": {
                            "items": [{
                                "id": rid,
                                "kind": "markdown",
                                "mime_type": "text/markdown",
                                "title": "Remote Pending Note",
                                "content_inline": "Pulled remote body",
                                "blob_sha256": null,
                                "folder_id": null,
                                "encryption_mode": "none",
                                "encryption_meta": null,
                                "ai_index_status": "indexed",
                                "byte_size": 18,
                                "metadata": {},
                                "pinned": false,
                                "revision": 1,
                                "created_at": 1500,
                                "updated_at": 1500,
                                "deleted_at": null,
                                "tags": [],
                                "backlinks": [],
                                "outgoing_links": []
                            }],
                            "folders": [],
                            "tags": [],
                            "config": []
                        }
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}".to_string())
        }
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");
    ws.select_item(Some(&local_a.item.id))
        .expect("select local A");

    let (tx_pull, rx_pull) = oneshot::channel::<()>();
    pull_gates.lock().expect("gates").push_back(rx_pull);
    let resolve_runner = ws
        .begin_resolve_graph_item(&remote_id)
        .expect("begin remote resolve");
    let resolve_ticket = resolve_runner.ticket().clone();
    let resolve_handle = ws.tokio_handle().spawn(resolve_runner.run());
    assert_eq!(
        ws.graph_state().resolving_item_id.as_deref(),
        Some(remote_id.as_str())
    );

    ws.select_item(Some(&local_b.item.id))
        .expect("select local B while remote resolve is pending");
    assert!(ws.graph_state().resolving_item_id.is_none());

    let _ = tx_pull.send(());
    let resolve_res = ws
        .tokio_handle()
        .block_on(resolve_handle)
        .expect("join resolve handle");
    assert!(
        !ws.finish_resolve_graph_item(&resolve_ticket, resolve_res)
            .expect("stale resolve must return false"),
        "selecting local item must cancel pending remote resolve"
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(local_b.item.id.as_str())
    );
    assert_eq!(ws.layout().draft.content_draft, "Body B");

    let reselect_runner = ws
        .begin_resolve_graph_item(&remote_id)
        .expect("begin second resolve");
    let reselect_ticket = reselect_runner.ticket().clone();
    let reselect_res = ws.tokio_handle().block_on(reselect_runner.run());
    ws.select_item(Some(&local_b.item.id))
        .expect("re-selecting current local item cancels pending resolve");
    assert!(
        !ws.finish_resolve_graph_item(&reselect_ticket, reselect_res)
            .expect("re-selection must keep current local item")
    );
    assert_eq!(
        ws.layout().draft.selected_item_id.as_deref(),
        Some(local_b.item.id.as_str())
    );
}

#[test]
fn item_mutations_and_sync_pull_invalidate_search_cache_and_tickets() {
    let (_temp, mut ws) = open_test_workspace();

    let note_a = ws
        .create_item(LinuxItemCreate {
            title: "Quantum Initial".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("quantum mechanics baseline".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create note A");

    let mut ai_st = AiIndexState::default();
    ai_st.is_vault_blocked = true;
    assert!(ai_st.is_vault_blocked);

    let initial = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("initial search");
    assert_eq!(initial.hits.len(), 1);
    assert!(
        ws.search_state()
            .matches_active_results("quantum", None, None)
    );

    let server = MockServer::start(move |req| async move {
        if req.path == "/v1/search" {
            return MockHttpResponse::json(
                200,
                json!({
                    "query": "quantum",
                    "mode_requested": "hybrid",
                    "mode_used": "hybrid",
                    "degraded": false,
                    "total": 1,
                    "limit": 50,
                    "offset": 0,
                    "results": [{
                        "item_id": "stale-hit",
                        "title": "Stale Remote Result",
                        "kind": "markdown",
                        "mime_type": "text/markdown",
                        "snippet": "stale quantum",
                        "score": 0.9
                    }]
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path == "/v1/sync/delta" {
            return MockHttpResponse::json(
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": 1,
                    "has_more": false,
                    "entries": [{
                        "seq": 1,
                        "entity_type": "item",
                        "entity_id": "remote-quantum-99",
                        "op": "upsert",
                        "payload": null,
                        "created_at": 2000
                    }],
                    "entities": {
                        "items": [{
                            "id": "remote-quantum-99",
                            "kind": "markdown",
                            "mime_type": "text/markdown",
                            "title": "Quantum Pulled Note",
                            "content_inline": "quantum pulled from sync",
                            "blob_sha256": null,
                            "folder_id": null,
                            "encryption_mode": "none",
                            "encryption_meta": null,
                            "ai_index_status": "indexed",
                            "byte_size": 24,
                            "metadata": {},
                            "pinned": false,
                            "revision": 1,
                            "created_at": 2000,
                            "updated_at": 2000,
                            "deleted_at": null,
                            "tags": [],
                            "backlinks": [],
                            "outgoing_links": []
                        }],
                        "folders": [],
                        "tags": [],
                        "config": []
                    }
                })
                .to_string(),
            );
        }
        if req.method == "POST" && req.path == "/v1/sync/push" {
            return MockHttpResponse::json(
                200,
                json!({
                    "applied": [],
                    "conflicts": [],
                    "errors": []
                })
                .to_string(),
            );
        }
        MockHttpResponse::json(404, "{}".to_string())
    });

    ws.configure_sync(&server.base_url, Some("tok".to_string()))
        .expect("configure sync");

    let inflight_create = ws
        .begin_search("quantum", SearchMode::Hybrid, None, None, 50, 0)
        .expect("begin search before create");
    let create_ticket = inflight_create.ticket().clone();
    let create_res = ws.tokio_handle().block_on(inflight_create.run());

    let note_b = ws
        .create_item(LinuxItemCreate {
            title: "Quantum Second".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("quantum entanglement".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: Vec::new(),
            encrypt: false,
        })
        .expect("create note B");
    assert!(!ws.search_state().is_searching);
    assert!(ws.search_state().hits.is_empty());
    assert!(
        !ws.search_state()
            .matches_active_results("quantum", None, None)
    );
    assert!(!ws.finish_search(&create_ticket, create_res));

    let after_create = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("search after create");
    assert_eq!(after_create.hits.len(), 2);
    assert!(
        ws.search_state()
            .matches_active_results("quantum", None, None)
    );

    ws.select_item(Some(&note_a.item.id))
        .expect("select note A");
    ws.layout_mut().draft.title_draft = "Quantum Revised".to_string();
    ws.layout_mut().draft.content_draft = "quantum revised snippet".to_string();
    assert!(matches!(
        ws.save_dirty_draft("owner").expect("save draft"),
        SaveDraftOutcome::Saved(_)
    ));
    assert!(
        !ws.search_state()
            .matches_active_results("quantum", None, None)
    );
    assert!(ws.search_state().hits.is_empty());

    let after_save = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("search after save");
    assert!(
        after_save
            .hits
            .iter()
            .any(|h| h.item_id == note_a.item.id && h.title == "Quantum Revised")
    );

    ws.delete_item(&note_b.item.id, false, "owner")
        .expect("soft delete note B");
    assert!(
        !ws.search_state()
            .matches_active_results("quantum", None, None)
    );
    let after_delete = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("search after delete");
    assert_eq!(after_delete.hits.len(), 1);
    assert_eq!(after_delete.hits[0].item_id, note_a.item.id);

    ws.restore_item_revision(&note_b.item.id, 1, "owner")
        .expect("restore note B");
    assert!(
        !ws.search_state()
            .matches_active_results("quantum", None, None)
    );
    let after_restore = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("search after restore");
    assert_eq!(after_restore.hits.len(), 2);

    let inflight_sync = ws
        .begin_search("quantum", SearchMode::Hybrid, None, None, 50, 0)
        .expect("begin search before sync");
    let sync_ticket = inflight_sync.ticket().clone();
    let sync_res = ws.tokio_handle().block_on(inflight_sync.run());

    let report = ws.pull_now().expect("pull remote note");
    assert_eq!(report.pulled_changes, 1);
    assert!(!ws.search_state().is_searching);
    assert!(ws.search_state().hits.is_empty());
    assert!(
        !ws.search_state()
            .matches_active_results("quantum", None, None)
    );
    assert!(!ws.finish_search(&sync_ticket, sync_res));

    let after_pull = ws
        .search_with_mode("quantum", SearchMode::Local, None, None, 50, 0)
        .expect("search after sync pull");
    assert_eq!(after_pull.hits.len(), 3);
    assert!(
        after_pull
            .hits
            .iter()
            .any(|h| h.item_id == "remote-quantum-99" && h.title == "Quantum Pulled Note")
    );
}

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use typica_linux_core::{
    AuthHttpClient, AuthTokenScope, AuthTokenType, CreateAuthTokenRequest, InMemoryKeyring,
    LinuxCoreError, LinuxWorkspaceState, SecretKeyring, TokenExpiryPreset,
};

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    authorization: Option<String>,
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
            &RecordedRequest,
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
        let wrapped: RouteHandler =
            Arc::new(move |req: &RecordedRequest| Box::pin(handler(req.clone())));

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
                                let resp = h(&req).await;
                                let reason = match resp.status {
                                    200 => "OK",
                                    201 => "Created",
                                    400 => "Bad Request",
                                    401 => "Unauthorized",
                                    403 => "Forbidden",
                                    404 => "Not Found",
                                    409 => "Conflict",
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
            let end = pos + 4;
            header_end = Some(end);
            let head_str = String::from_utf8_lossy(&buf[..pos]);
            for line in head_str.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse().unwrap_or(0);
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
    let head = String::from_utf8_lossy(&buf[..end]);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let mut authorization = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("authorization")
        {
            authorization = Some(v.trim().to_string());
        }
    }
    let body_end = (end + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[end..body_end]).to_string();

    RecordedRequest {
        method,
        target,
        authorization,
        body,
    }
}

fn make_workspace() -> (TempDir, LinuxWorkspaceState) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring: Arc<dyn SecretKeyring> = Arc::new(InMemoryKeyring::new());
    let ws = LinuxWorkspaceState::open(db_path, blobs_dir, 64 * 1024 * 1024, keyring)
        .expect("open workspace");
    (dir, ws)
}

#[test]
fn token_client_list_create_revoke_scope_and_folder_scope_serialization_and_redaction() {
    let empty_name =
        CreateAuthTokenRequest::new("   ", AuthTokenType::Pat, vec![AuthTokenScope::ItemsRead]);
    assert!(matches!(
        empty_name.normalized(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let empty_scopes = CreateAuthTokenRequest::new("CI", AuthTokenType::Pat, vec![]);
    assert!(matches!(
        empty_scopes.normalized(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let mut owner_with_folder = CreateAuthTokenRequest::new(
        "Owner With Folder",
        AuthTokenType::Pat,
        vec![AuthTokenScope::Owner],
    );
    owner_with_folder.folder_scope = Some(vec!["fld_1".to_string()]);
    assert!(matches!(
        owner_with_folder.normalized(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let mcp_owner =
        CreateAuthTokenRequest::new("MCP Owner", AuthTokenType::Mcp, vec![AuthTokenScope::Owner]);
    assert!(matches!(
        mcp_owner.normalized(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let mut zero_expiry = CreateAuthTokenRequest::new(
        "Zero Expiry",
        AuthTokenType::Pat,
        vec![AuthTokenScope::ItemsRead],
    );
    zero_expiry.expires_in_seconds = Some(0);
    assert!(matches!(
        zero_expiry.normalized(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let mut raw_req = CreateAuthTokenRequest::new(
        "  Claude Desktop MCP  ",
        AuthTokenType::Mcp,
        vec![
            AuthTokenScope::ItemsRead,
            AuthTokenScope::Search,
            AuthTokenScope::ItemsRead,
            AuthTokenScope::AiRead,
        ],
    );
    raw_req.folder_scope = Some(vec![
        "  fld_alpha  ".to_string(),
        "".to_string(),
        "fld_beta".to_string(),
        "fld_alpha".to_string(),
    ]);
    raw_req.expires_in_seconds = Some(604_800);
    let normalized_req = raw_req.normalized().expect("normalized request");
    let serialized = serde_json::to_value(&normalized_req).expect("serialize request");
    assert_eq!(serialized["name"], "Claude Desktop MCP");
    assert_eq!(serialized["token_type"], "mcp");
    assert_eq!(
        serialized["scopes"],
        serde_json::json!(["items:read", "search", "ai:read"])
    );
    assert_eq!(
        serialized["folder_scope"],
        serde_json::json!(["fld_alpha", "fld_beta"])
    );
    assert_eq!(serialized["expires_in_seconds"], 604_800);

    let bearer_secret = "typ_owner_bearer_secret_42";
    let created_secret = "typ_created_plaintext_secret_99";
    let server = MockServer::start(move |req| {
        let b_sec = bearer_secret.to_string();
        let c_sec = created_secret.to_string();
        async move {
            if req.method == "GET" && req.target == "/v1/auth/tokens" {
                return MockHttpResponse::json(
                    200,
                    r#"{"tokens":[{"id":"tok_1","name":"Existing PAT","token_type":"pat","scopes":["items:read","items:write"],"folder_scope":["fld_1"],"expires_at":1735689600000,"last_used_at":null,"revoked_at":null,"created_at":1735603200000}]}"#,
                );
            }
            if req.method == "POST" && req.target == "/v1/auth/tokens" {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).expect("create token json");
                if parsed["name"] == "Echo Error" {
                    return MockHttpResponse::json(
                        403,
                        format!("{{\"error\":\"Forbidden for token {b_sec}\"}}"),
                    );
                }
                assert_eq!(parsed["name"], "Claude Desktop MCP");
                assert_eq!(parsed["token_type"], "mcp");
                assert_eq!(
                    parsed["scopes"],
                    serde_json::json!(["items:read", "search", "ai:read"])
                );
                assert_eq!(
                    parsed["folder_scope"],
                    serde_json::json!(["fld_alpha", "fld_beta"])
                );
                assert_eq!(parsed["expires_in_seconds"], 604_800);
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"id":"tok_2","name":"Claude Desktop MCP","token":"{c_sec}","token_type":"mcp","scopes":["items:read","search","ai:read"],"folder_scope":["fld_alpha","fld_beta"],"expires_at":1736208000000,"created_at":1735603200000}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/auth/tokens/tok_2" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"id":"tok_2","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Token not found"}"#)
        }
    });

    let client = AuthHttpClient::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    rt.block_on(async {
        assert!(matches!(
            client
                .list_tokens("http://notes.example.com", bearer_secret)
                .await,
            Err(LinuxCoreError::InvalidInput(_))
        ));

        let listed = client
            .list_tokens(&server.base_url, bearer_secret)
            .await
            .expect("list tokens");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "tok_1");
        assert_eq!(listed[0].folder_scope, Some(vec!["fld_1".to_string()]));

        let err_req = CreateAuthTokenRequest::new(
            "Echo Error",
            AuthTokenType::Pat,
            vec![AuthTokenScope::ItemsRead],
        );
        let err = client
            .create_token(&server.base_url, bearer_secret, &err_req)
            .await
            .expect_err("403 error");
        let err_text = err.to_string();
        assert!(!err_text.contains(bearer_secret));
        assert!(err_text.contains("[REDACTED]"));

        let created = client
            .create_token(&server.base_url, bearer_secret, &raw_req)
            .await
            .expect("create token");
        assert_eq!(created.id, "tok_2");
        assert_eq!(created.token, created_secret);
        let debug_str = format!("{created:?}");
        assert!(!debug_str.contains(created_secret));
        assert!(debug_str.contains("[REDACTED]"));

        let revoked = client
            .revoke_token(&server.base_url, bearer_secret, "tok_2")
            .await
            .expect("revoke token");
        assert!(revoked.ok);
        assert_eq!(revoked.id, "tok_2");
    });

    let recorded = server.requests();
    assert!(
        recorded
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer typ_owner_bearer_secret_42"))
    );
}

#[test]
fn workspace_token_lifecycle_one_time_reveal_and_concurrent_revoke_tracking() {
    let (_dir, mut ws) = make_workspace();

    let created_secret_1 = "typ_once_only_secret_111";
    let created_secret_2 = "typ_once_only_secret_222";
    let create_count = Arc::new(Mutex::new(0usize));
    let create_count_ref = create_count.clone();

    let server = MockServer::start(move |req| {
        let count_ref = create_count_ref.clone();
        let s1 = created_secret_1.to_string();
        let s2 = created_secret_2.to_string();
        async move {
            if req.method == "GET" && req.target == "/v1/auth/tokens" {
                return MockHttpResponse::json(
                    200,
                    r#"{"tokens":[{"id":"tok_existing_1","name":"Backup CLI","token_type":"pat","scopes":["items:read","search"],"folder_scope":null,"expires_at":null,"last_used_at":null,"revoked_at":null,"created_at":1735603100000},{"id":"tok_existing_2","name":"Old Script","token_type":"pat","scopes":["items:read"],"folder_scope":["fld_old"],"expires_at":null,"last_used_at":null,"revoked_at":null,"created_at":1735603000000}]}"#,
                );
            }
            if req.method == "POST" && req.target == "/v1/auth/tokens" {
                let mut guard = count_ref.lock().expect("create count");
                *guard += 1;
                let idx = *guard;
                let body: serde_json::Value = serde_json::from_str(&req.body).expect("create json");
                if idx == 1 {
                    assert_eq!(body["name"], "Scoped Reader");
                    assert_eq!(body["token_type"], "pat");
                    assert_eq!(
                        body["scopes"],
                        serde_json::json!(["items:read", "items:write", "search"])
                    );
                    assert_eq!(body["folder_scope"], serde_json::json!(["fld_inbox"]));
                    assert_eq!(body["expires_in_seconds"], 2_592_000);
                    return MockHttpResponse::json(
                        201,
                        format!(
                            r#"{{"id":"tok_new_1","name":"Scoped Reader","token":"{s1}","token_type":"pat","scopes":["items:read","items:write","search"],"folder_scope":["fld_inbox"],"expires_at":1738195200000,"created_at":1735603200000}}"#
                        ),
                    );
                }
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"id":"tok_new_2","name":"MCP Agent","token":"{s2}","token_type":"mcp","scopes":["items:read","ai:read"],"folder_scope":null,"expires_at":null,"created_at":1735603300000}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/auth/tokens/tok_existing_2" {
                return MockHttpResponse::json(500, r#"{"error":"Revoke failed for existing 2"}"#);
            }
            if req.method == "DELETE" && req.target.starts_with("/v1/auth/tokens/") {
                let id = req.target.trim_start_matches("/v1/auth/tokens/");
                return MockHttpResponse::json(
                    200,
                    serde_json::json!({
                        "ok": true,
                        "id": id,
                        "revoked_at": 1735603500000i64
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Not found"}"#)
        }
    });

    let unauth = ws.load_tokens();
    assert!(matches!(unauth, Err(LinuxCoreError::Auth(_))));
    assert!(server.requests().is_empty());

    ws.configure_pat(&server.base_url, "typ_session_owner_token")
        .expect("configure pat");

    let initial = ws.load_tokens().expect("load tokens");
    assert_eq!(initial.len(), 2);
    assert_eq!(ws.token_state().active_tokens.len(), 2);
    assert!(ws.token_state().revealed_token().is_none());

    ws.token_state_mut().draft_name = "Scoped Reader".to_string();
    ws.token_state_mut().draft_token_type = AuthTokenType::Pat;
    ws.token_state_mut().draft_scopes = BTreeSet::from([
        AuthTokenScope::ItemsRead,
        AuthTokenScope::ItemsWrite,
        AuthTokenScope::Search,
    ]);
    ws.token_state_mut().draft_folder_scope_text = "fld_inbox".to_string();
    ws.token_state_mut().draft_expiry_preset = TokenExpiryPreset::ThirtyDays;

    let created = ws
        .create_token_from_inputs()
        .expect("create token from inputs");
    assert_eq!(created.id, "tok_new_1");
    assert_eq!(created.token, created_secret_1);

    let revealed = ws
        .token_state()
        .revealed_token()
        .expect("revealed once after creation");
    assert_eq!(revealed.id, "tok_new_1");
    assert_eq!(revealed.token(), created_secret_1);

    let state_debug = format!("{:?}", ws.token_state());
    assert!(!state_debug.contains(created_secret_1));
    assert!(state_debug.contains("[REDACTED]"));
    assert!(
        !ws.token_state()
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains(created_secret_1)
    );
    assert!(ws.token_state().draft_name.is_empty());
    assert!(ws.token_state().draft_folder_scope_text.is_empty());

    ws.clear_revealed_token();
    assert!(ws.token_state().revealed_token().is_none());

    ws.create_token(CreateAuthTokenRequest::new(
        "MCP Agent",
        AuthTokenType::Mcp,
        vec![AuthTokenScope::ItemsRead, AuthTokenScope::AiRead],
    ))
    .expect("create second token");
    assert_eq!(
        ws.token_state().revealed_token().map(|r| r.token()),
        Some(created_secret_2)
    );

    ws.revoke_token("tok_new_2").expect("revoke newly created");
    assert!(ws.token_state().revealed_token().is_none());

    let t_1 = ws.begin_revoke_token("tok_existing_1").expect("begin 1");
    let t_2 = ws.begin_revoke_token("tok_existing_2").expect("begin 2");
    assert_eq!(
        ws.token_state().revoking_ids,
        BTreeSet::from(["tok_existing_1".to_string(), "tok_existing_2".to_string()])
    );
    assert!(!format!("{t_1:?}").contains("typ_session_owner_token"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = AuthHttpClient::new();
    let (r1, r2) = rt.block_on(async {
        tokio::join!(
            client.execute_revoke_token(&t_1),
            client.execute_revoke_token(&t_2)
        )
    });

    assert!(ws.finish_revoke_token(t_1, r1));
    assert!(!ws.finish_revoke_token(t_2, r2));
    assert!(ws.token_state().revoking_ids.is_empty());
    assert!(
        ws.token_state()
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("Revoke failed for existing 2")
    );
    assert!(
        ws.token_state()
            .active_tokens
            .iter()
            .any(|t| t.id == "tok_existing_2")
    );
    assert!(
        !ws.token_state()
            .active_tokens
            .iter()
            .any(|t| t.id == "tok_existing_1")
    );
}

#[test]
fn endpoint_switch_logout_and_lock_invalidate_token_state_and_inflight_tickets() {
    let (_dir, mut ws) = make_workspace();
    ws.set_local_pin("2468").expect("set local pin");

    let server_a = MockServer::start(|req| async move {
        if req.method == "GET" && req.target == "/v1/auth/tokens" {
            return MockHttpResponse::json(
                200,
                r#"{"tokens":[{"id":"tok_a1","name":"Endpoint A Key","token_type":"pat","scopes":["items:read"],"folder_scope":null,"expires_at":null,"last_used_at":null,"revoked_at":null,"created_at":1735603200000}]}"#,
            );
        }
        if req.method == "POST" && req.target == "/v1/auth/tokens" {
            return MockHttpResponse::json(
                201,
                r#"{"id":"tok_a2","name":"Endpoint A Created","token":"typ_endpoint_a_secret","token_type":"pat","scopes":["items:read"],"folder_scope":null,"expires_at":null,"created_at":1735603300000}"#,
            );
        }
        if req.method == "DELETE" && req.target == "/v1/auth/tokens/tok_a1" {
            return MockHttpResponse::json(
                200,
                r#"{"ok":true,"id":"tok_a1","revoked_at":1735603400000}"#,
            );
        }
        if req.method == "POST" && req.target == "/v1/auth/logout" {
            return MockHttpResponse::json(200, r#"{"ok":true}"#);
        }
        MockHttpResponse::json(404, "{}")
    });

    let server_b = MockServer::start(|req| async move {
        if req.method == "GET" && req.target == "/v1/auth/tokens" {
            return MockHttpResponse::json(
                200,
                r#"{"tokens":[{"id":"tok_b1","name":"Endpoint B Key","token_type":"mcp","scopes":["search"],"folder_scope":null,"expires_at":null,"last_used_at":null,"revoked_at":null,"created_at":1735603600000}]}"#,
            );
        }
        if req.method == "POST" && req.target == "/v1/auth/logout" {
            return MockHttpResponse::json(200, r#"{"ok":true}"#);
        }
        MockHttpResponse::json(404, "{}")
    });

    ws.configure_pat(&server_a.base_url, "pat_endpoint_a")
        .expect("configure pat A");
    ws.load_tokens().expect("load A");
    ws.create_token(CreateAuthTokenRequest::new(
        "Endpoint A Created",
        AuthTokenType::Pat,
        vec![AuthTokenScope::ItemsRead],
    ))
    .expect("create A");
    assert_eq!(ws.token_state().active_tokens.len(), 2);
    assert!(ws.token_state().revealed_token().is_some());

    ws.token_state_mut().draft_name = "Half Typed".to_string();
    ws.token_state_mut().draft_folder_scope_text = "fld_draft".to_string();

    let t_load_a = ws.begin_load_tokens().expect("begin load A");
    let t_create_a = ws
        .begin_create_token(CreateAuthTokenRequest::new(
            "Inflight A",
            AuthTokenType::Pat,
            vec![AuthTokenScope::ItemsRead],
        ))
        .expect("begin create A");
    let t_revoke_a = ws.begin_revoke_token("tok_a1").expect("begin revoke A");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = AuthHttpClient::new();
    let (res_load_a, res_create_a, res_revoke_a) = rt.block_on(async {
        tokio::join!(
            client.execute_load_tokens(&t_load_a),
            client.execute_create_token(&t_create_a),
            client.execute_revoke_token(&t_revoke_a),
        )
    });

    ws.configure_pat(&server_b.base_url, "pat_endpoint_b")
        .expect("switch to endpoint B");

    assert!(ws.token_state().tokens.is_empty());
    assert!(ws.token_state().active_tokens.is_empty());
    assert!(ws.token_state().revealed_token().is_none());
    assert!(!ws.token_state().is_loading);
    assert!(!ws.token_state().is_creating);
    assert!(ws.token_state().revoking_ids.is_empty());
    assert!(ws.token_state().draft_name.is_empty());
    assert!(ws.token_state().draft_folder_scope_text.is_empty());

    assert!(!ws.finish_load_tokens(t_load_a, res_load_a));
    assert!(ws.finish_create_token(t_create_a, res_create_a).is_none());
    assert!(!ws.finish_revoke_token(t_revoke_a, res_revoke_a));
    assert!(ws.token_state().tokens.is_empty());
    assert!(ws.token_state().revealed_token().is_none());

    let loaded_b = ws.load_tokens().expect("load B");
    assert_eq!(loaded_b.len(), 1);
    assert_eq!(loaded_b[0].id, "tok_b1");

    ws.logout_sync().expect("logout B");
    assert!(ws.token_state().tokens.is_empty());
    assert!(ws.token_state().active_tokens.is_empty());
    assert!(ws.token_state().revealed_token().is_none());

    ws.configure_pat(&server_a.base_url, "pat_endpoint_a_2")
        .expect("reconfigure A");
    ws.create_token(CreateAuthTokenRequest::new(
        "Before Lock",
        AuthTokenType::Pat,
        vec![AuthTokenScope::ItemsRead],
    ))
    .expect("create before lock");
    assert!(ws.token_state().revealed_token().is_some());
    assert!(!ws.token_state().tokens.is_empty());

    ws.lock_app().expect("lock app");
    assert!(ws.token_state().tokens.is_empty());
    assert!(ws.token_state().active_tokens.is_empty());
    assert!(ws.token_state().revealed_token().is_none());

    let openapi = include_str!("../../../../specs/openapi.yaml");
    assert!(openapi.contains("/v1/auth/tokens:"));
    assert!(openapi.contains("/v1/auth/tokens/{id}:"));
}

#[test]
fn clear_revealed_token_while_create_is_pending_suppresses_reveal_but_records_token() {
    let (_dir, mut ws) = make_workspace();
    let hidden_secret = "typ_secret_must_not_leak_after_close";
    let subsequent_secret = "typ_secret_shown_on_normal_create";

    let count = Arc::new(Mutex::new(0usize));
    let count_ref = count.clone();
    let server = MockServer::start(move |req| {
        let count_inner = count_ref.clone();
        let s1 = hidden_secret.to_string();
        let s2 = subsequent_secret.to_string();
        async move {
            if req.method == "POST" && req.target == "/v1/auth/tokens" {
                let mut guard = count_inner.lock().expect("create count");
                *guard += 1;
                let idx = *guard;
                if idx == 1 {
                    return MockHttpResponse::json(
                        201,
                        format!(
                            r#"{{"id":"tok_pending_close","name":"Closed Midflight","token":"{s1}","token_type":"pat","scopes":["items:read"],"folder_scope":null,"expires_at":null,"created_at":1735603200000}}"#
                        ),
                    );
                }
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"id":"tok_normal_next","name":"Normal Next","token":"{s2}","token_type":"mcp","scopes":["items:read","search"],"folder_scope":null,"expires_at":null,"created_at":1735603300000}}"#
                    ),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_owner_token")
        .expect("configure pat");
    ws.token_state_mut().draft_name = "Closed Midflight".to_string();
    ws.token_state_mut().draft_folder_scope_text = "fld_pending".to_string();

    let ticket = ws
        .begin_create_token(CreateAuthTokenRequest::new(
            "Closed Midflight",
            AuthTokenType::Pat,
            vec![AuthTokenScope::ItemsRead],
        ))
        .expect("begin create");
    assert!(ws.token_state().is_creating);

    ws.clear_revealed_token();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = AuthHttpClient::new();
    let res = rt.block_on(client.execute_create_token(&ticket));

    let finished = ws.finish_create_token(ticket, res);
    assert!(finished.is_none());
    assert!(!ws.token_state().is_creating);
    assert!(ws.token_state().revealed_token().is_none());
    assert!(
        ws.token_state()
            .tokens
            .iter()
            .any(|t| t.id == "tok_pending_close")
    );
    assert!(
        ws.token_state()
            .active_tokens
            .iter()
            .any(|t| t.id == "tok_pending_close")
    );
    assert!(ws.token_state().draft_name.is_empty());
    assert!(ws.token_state().draft_folder_scope_text.is_empty());
    assert!(
        !ws.token_state()
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains(hidden_secret)
    );

    let next_ticket = ws
        .begin_create_token(CreateAuthTokenRequest::new(
            "Normal Next",
            AuthTokenType::Mcp,
            vec![AuthTokenScope::ItemsRead, AuthTokenScope::Search],
        ))
        .expect("begin next create");
    let next_res = rt.block_on(client.execute_create_token(&next_ticket));
    let next_finished = ws.finish_create_token(next_ticket, next_res);
    assert_eq!(
        next_finished.as_ref().map(|c| c.id.as_str()),
        Some("tok_normal_next")
    );
    assert_eq!(
        ws.token_state().revealed_token().map(|r| r.token()),
        Some(subsequent_secret)
    );
    assert!(
        ws.token_state()
            .tokens
            .iter()
            .any(|t| t.id == "tok_normal_next")
    );
}

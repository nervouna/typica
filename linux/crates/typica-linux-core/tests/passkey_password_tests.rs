use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use typica_linux_core::{
    AuthHttpClient, ChangePasswordRequest, InMemoryKeyring, LinuxCoreError, LinuxWorkspaceState,
    SecretKeyring,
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
    retry_after: Option<u64>,
    body: String,
}

impl MockHttpResponse {
    fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            retry_after: None,
            body: body.into(),
        }
    }

    fn json_with_retry_after(status: u16, retry_after: u64, body: impl Into<String>) -> Self {
        Self {
            status,
            retry_after: Some(retry_after),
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
                                    429 => "Too Many Requests",
                                    _ => "Internal Server Error",
                                };
                                let retry_header = resp
                                    .retry_after
                                    .map(|s| format!("Retry-After: {s}\r\n"))
                                    .unwrap_or_default();
                                let raw = format!(
                                    "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp.status,
                                    reason,
                                    retry_header,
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
fn passkey_client_list_revoke_and_error_handling_403_404_with_redaction() {
    let bearer_secret = "typ_session_secret_abc";
    let pat_token = "typ_pat_no_session_xyz";

    let server = MockServer::start(move |req| {
        let b_sec = bearer_secret.to_string();
        let p_sec = pat_token.to_string();
        async move {
            if req.method == "GET" && req.target == "/v1/auth/passkeys" {
                if req.authorization.as_deref() == Some("Bearer missing_scope") {
                    return MockHttpResponse::json(
                        403,
                        r#"{"error":"Forbidden","message":"Owner scope required"}"#,
                    );
                }
                return MockHttpResponse::json(
                    200,
                    r#"{"passkeys":[{"credential_id":"cred_mac_1","device_name":"MacBook Touch ID","transports":["internal","hybrid"],"created_at":1735603200000,"last_used_at":1735603900000},{"credential_id":"cred/usb+2==","device_name":"YubiKey 5","transports":["usb"],"created_at":1735600000000,"last_used_at":null}]}"#,
                );
            }
            if req.method == "DELETE" && req.target == "/v1/auth/passkeys/cred%2Fusb%2B2%3D%3D" {
                if req.authorization.as_deref() == Some(&format!("Bearer {p_sec}")) {
                    return MockHttpResponse::json(
                        403,
                        format!(
                            r#"{{"error":"Forbidden","message":"Revoking passkeys requires an owner session for {p_sec}"}}"#
                        ),
                    );
                }
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"credential_id":"cred/usb+2==","deleted":true}"#,
                );
            }
            if req.method == "DELETE" && req.target == "/v1/auth/passkeys/cred_missing" {
                return MockHttpResponse::json(
                    404,
                    format!(r#"{{"error":"Passkey not found ({b_sec})"}}"#),
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Not found"}"#)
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
                .list_passkeys("http://notes.example.com", bearer_secret)
                .await,
            Err(LinuxCoreError::InvalidInput(_))
        ));
        assert!(matches!(
            client.list_passkeys(&server.base_url, "   ").await,
            Err(LinuxCoreError::Auth(_))
        ));
        assert!(matches!(
            client
                .revoke_passkey(&server.base_url, bearer_secret, "   ")
                .await,
            Err(LinuxCoreError::InvalidInput(_))
        ));

        let listed = client
            .list_passkeys(&server.base_url, bearer_secret)
            .await
            .expect("list passkeys");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].credential_id, "cred_mac_1");
        assert_eq!(listed[0].device_name, "MacBook Touch ID");
        assert_eq!(listed[0].transports, vec!["internal", "hybrid"]);
        assert_eq!(listed[0].last_used_at, Some(1_735_603_900_000));
        assert_eq!(listed[1].credential_id, "cred/usb+2==");
        assert_eq!(listed[1].last_used_at, None);

        let err_403 = client
            .revoke_passkey(&server.base_url, pat_token, "cred/usb+2==")
            .await
            .expect_err("403 non-session");
        assert!(matches!(err_403, LinuxCoreError::Http { status: 403, .. }));
        let err_403_text = err_403.to_string();
        assert!(err_403_text.contains("Revoking passkeys requires an owner session"));
        assert!(!err_403_text.contains(pat_token));
        assert!(err_403_text.contains("[REDACTED]"));

        let err_404 = client
            .revoke_passkey(&server.base_url, bearer_secret, "cred_missing")
            .await
            .expect_err("404 missing passkey");
        assert!(matches!(err_404, LinuxCoreError::Http { status: 404, .. }));
        let err_404_text = err_404.to_string();
        assert!(err_404_text.contains("Passkey not found"));
        assert!(!err_404_text.contains(bearer_secret));
        assert!(err_404_text.contains("[REDACTED]"));

        let revoked = client
            .revoke_passkey(&server.base_url, bearer_secret, "cred/usb+2==")
            .await
            .expect("revoke passkey");
        assert!(revoked.ok);
        assert_eq!(revoked.credential_id, "cred/usb+2==");
        assert!(revoked.deleted);
    });
}

#[test]
fn password_rotation_client_validation_and_403_429_error_handling_with_redaction() {
    let empty_current = ChangePasswordRequest::new("", "new-strong-password", true);
    assert!(matches!(
        empty_current.validate(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let short_new = ChangePasswordRequest::new("current-pass", "short", true);
    assert!(matches!(
        short_new.validate(),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let current_secret = "old_owner_pass_secret_1";
    let new_secret = "new_owner_pass_secret_2";
    let valid_req = ChangePasswordRequest::new(current_secret, new_secret, true);
    let debug_str = format!("{valid_req:?}");
    assert!(!debug_str.contains(current_secret));
    assert!(!debug_str.contains(new_secret));
    assert!(debug_str.contains("[REDACTED]"));

    let session_secret = "typ_owner_session_token_42";
    let pat_secret = "typ_pat_token_99";
    let rate_limit_secret = "typ_rate_limited_token_77";

    let server = MockServer::start(move |req| {
        let s_sec = session_secret.to_string();
        let p_sec = pat_secret.to_string();
        let rl_sec = rate_limit_secret.to_string();
        let cur_sec = current_secret.to_string();
        let nxt_sec = new_secret.to_string();
        async move {
            if req.method == "PUT" && req.target == "/v1/auth/password" {
                if req.authorization.as_deref() == Some(&format!("Bearer {p_sec}")) {
                    return MockHttpResponse::json(
                        403,
                        r#"{"error":"Forbidden","message":"Changing password requires an owner session"}"#,
                    );
                }
                if req.authorization.as_deref() == Some(&format!("Bearer {rl_sec}")) {
                    return MockHttpResponse::json_with_retry_after(
                        429,
                        45,
                        format!(
                            r#"{{"error":"Too many password attempts ({rl_sec} {cur_sec} {nxt_sec})","retry_after_seconds":45}}"#
                        ),
                    );
                }
                assert_eq!(
                    req.authorization.as_deref(),
                    Some(format!("Bearer {s_sec}").as_str())
                );
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).expect("change password json");
                if parsed["current_password"] == "wrong-current" {
                    return MockHttpResponse::json(401, r#"{"error":"Invalid current password"}"#);
                }
                assert_eq!(parsed["current_password"], cur_sec);
                assert_eq!(parsed["new_password"], nxt_sec);
                let revoke = parsed["revoke_other_sessions"].as_bool().expect("bool");
                let revoked_sessions = if revoke { 3 } else { 0 };
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"ok":true,"updated_at":1735605000000,"revoked_sessions":{revoked_sessions}}}"#
                    ),
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Not found"}"#)
        }
    });

    let client = AuthHttpClient::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    rt.block_on(async {
        let err_403 = client
            .change_password(&server.base_url, pat_secret, &valid_req)
            .await
            .expect_err("403 non-session");
        assert!(matches!(err_403, LinuxCoreError::Http { status: 403, .. }));
        assert!(
            err_403
                .to_string()
                .contains("Changing password requires an owner session")
        );

        let err_429 = client
            .change_password(&server.base_url, rate_limit_secret, &valid_req)
            .await
            .expect_err("429 rate limited");
        assert!(matches!(err_429, LinuxCoreError::Http { status: 429, .. }));
        let err_429_text = err_429.to_string();
        assert!(err_429_text.contains("Too many password attempts"));
        assert!(err_429_text.contains("45"));
        assert!(!err_429_text.contains(rate_limit_secret));
        assert!(!err_429_text.contains(current_secret));
        assert!(!err_429_text.contains(new_secret));

        let wrong_req = ChangePasswordRequest::new("wrong-current", new_secret, true);
        let err_401 = client
            .change_password(&server.base_url, session_secret, &wrong_req)
            .await
            .expect_err("401 invalid current password");
        assert!(matches!(err_401, LinuxCoreError::Http { status: 401, .. }));
        assert!(err_401.to_string().contains("Invalid current password"));

        let ok_revoke = client
            .change_password(&server.base_url, session_secret, &valid_req)
            .await
            .expect("change password with session revocation");
        assert!(ok_revoke.ok);
        assert_eq!(ok_revoke.updated_at, 1_735_605_000_000);
        assert_eq!(ok_revoke.revoked_sessions, 3);

        let keep_sessions_req = ChangePasswordRequest::new(current_secret, new_secret, false);
        let ok_keep = client
            .change_password(&server.base_url, session_secret, &keep_sessions_req)
            .await
            .expect("change password keeping sessions");
        assert!(ok_keep.ok);
        assert_eq!(ok_keep.revoked_sessions, 0);
    });
}

#[test]
fn workspace_passkey_and_password_lifecycle_concurrent_revoke_and_errors() {
    let (_dir, mut ws) = make_workspace();

    let server = MockServer::start(|req| async move {
        if req.method == "GET" && req.target == "/v1/auth/passkeys" {
            return MockHttpResponse::json(
                200,
                r#"{"passkeys":[{"credential_id":"cred_1","device_name":"Linux Security Key","transports":["usb"],"created_at":1735603100000,"last_used_at":null},{"credential_id":"cred_2","device_name":"Gone Passkey","transports":["internal"],"created_at":1735603000000,"last_used_at":1735603050000}]}"#,
            );
        }
        if req.method == "DELETE" && req.target == "/v1/auth/passkeys/cred_1" {
            return MockHttpResponse::json(
                200,
                r#"{"ok":true,"credential_id":"cred_1","deleted":true}"#,
            );
        }
        if req.method == "DELETE" && req.target == "/v1/auth/passkeys/cred_2" {
            return MockHttpResponse::json(404, r#"{"error":"Passkey not found"}"#);
        }
        if req.method == "PUT" && req.target == "/v1/auth/password" {
            let body: serde_json::Value = serde_json::from_str(&req.body).expect("pw json");
            if body["current_password"] == "trigger-429" {
                return MockHttpResponse::json_with_retry_after(
                    429,
                    30,
                    r#"{"error":"Too many password attempts","retry_after_seconds":30}"#,
                );
            }
            return MockHttpResponse::json(
                200,
                r#"{"ok":true,"updated_at":1735605123000,"revoked_sessions":2}"#,
            );
        }
        MockHttpResponse::json(404, r#"{"error":"Not found"}"#)
    });

    assert!(matches!(ws.load_passkeys(), Err(LinuxCoreError::Auth(_))));
    assert!(matches!(
        ws.revoke_passkey("cred_1"),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(matches!(
        ws.change_password(ChangePasswordRequest::new(
            "current-pw",
            "new-strong-pw",
            true
        )),
        Err(LinuxCoreError::Auth(_))
    ));
    assert!(server.requests().is_empty());

    ws.configure_pat(&server.base_url, "typ_owner_session_token")
        .expect("configure session");

    let listed = ws.load_passkeys().expect("load passkeys");
    assert_eq!(listed.len(), 2);
    assert_eq!(ws.passkey_state().passkeys.len(), 2);

    let t1 = ws.begin_revoke_passkey("cred_1").expect("begin revoke 1");
    let t2 = ws.begin_revoke_passkey("cred_2").expect("begin revoke 2");
    assert_eq!(
        ws.passkey_state().revoking_ids,
        BTreeSet::from(["cred_1".to_string(), "cred_2".to_string()])
    );
    assert!(!format!("{t1:?}").contains("typ_owner_session_token"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = AuthHttpClient::new();
    let (r1, r2) = rt.block_on(async {
        tokio::join!(
            client.execute_revoke_passkey(&t1),
            client.execute_revoke_passkey(&t2)
        )
    });

    assert!(ws.finish_revoke_passkey(t1, r1));
    assert!(!ws.finish_revoke_passkey(t2, r2));
    assert!(ws.passkey_state().revoking_ids.is_empty());
    assert!(
        ws.passkey_state()
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("Passkey not found")
    );
    assert!(
        !ws.passkey_state()
            .passkeys
            .iter()
            .any(|p| p.credential_id == "cred_1")
    );
    assert!(
        ws.passkey_state()
            .passkeys
            .iter()
            .any(|p| p.credential_id == "cred_2")
    );

    let pw_ok = ws
        .change_password(ChangePasswordRequest::new(
            "current-owner-pass",
            "rotated-owner-pass",
            true,
        ))
        .expect("rotate password");
    assert!(pw_ok.ok);
    assert_eq!(pw_ok.revoked_sessions, 2);
    assert_eq!(ws.password_state().last_rotated_at, Some(1_735_605_123_000));
    assert_eq!(ws.password_state().last_revoked_sessions, Some(2));
    assert!(ws.password_state().error_message.is_none());
    assert!(
        ws.password_state()
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains("2")
    );

    let err_429 = ws
        .change_password(ChangePasswordRequest::new(
            "trigger-429",
            "another-strong-pw",
            true,
        ))
        .expect_err("429 error");
    assert!(matches!(err_429, LinuxCoreError::Http { status: 429, .. }));
    let pw_err = ws.password_state().error_message.as_deref().unwrap_or("");
    assert!(pw_err.contains("Too many password attempts"));
    assert!(pw_err.contains("30"));
    assert!(!pw_err.contains("another-strong-pw"));
    assert!(!pw_err.contains("trigger-429"));
}

#[test]
fn endpoint_switch_logout_and_lock_invalidate_passkey_and_password_tickets() {
    let (_dir, mut ws) = make_workspace();
    ws.set_local_pin("2468").expect("set local pin");

    let server_a = MockServer::start(|req| async move {
        if req.method == "GET" && req.target == "/v1/auth/passkeys" {
            return MockHttpResponse::json(
                200,
                r#"{"passkeys":[{"credential_id":"cred_a1","device_name":"Key A","transports":["usb"],"created_at":1735603200000,"last_used_at":null}]}"#,
            );
        }
        if req.method == "DELETE" && req.target == "/v1/auth/passkeys/cred_a1" {
            return MockHttpResponse::json(
                200,
                r#"{"ok":true,"credential_id":"cred_a1","deleted":true}"#,
            );
        }
        if req.method == "PUT" && req.target == "/v1/auth/password" {
            return MockHttpResponse::json(
                200,
                r#"{"ok":true,"updated_at":1735605200000,"revoked_sessions":1}"#,
            );
        }
        if req.method == "POST" && req.target == "/v1/auth/logout" {
            return MockHttpResponse::json(200, r#"{"ok":true}"#);
        }
        MockHttpResponse::json(404, "{}")
    });

    let server_b = MockServer::start(|req| async move {
        if req.method == "GET" && req.target == "/v1/auth/passkeys" {
            return MockHttpResponse::json(
                200,
                r#"{"passkeys":[{"credential_id":"cred_b1","device_name":"Key B","transports":["internal"],"created_at":1735603600000,"last_used_at":null}]}"#,
            );
        }
        if req.method == "POST" && req.target == "/v1/auth/logout" {
            return MockHttpResponse::json(200, r#"{"ok":true}"#);
        }
        MockHttpResponse::json(404, "{}")
    });

    ws.configure_pat(&server_a.base_url, "session_endpoint_a")
        .expect("configure A");
    ws.load_passkeys().expect("load A");
    assert_eq!(ws.passkey_state().passkeys.len(), 1);

    let t_load_a = ws.begin_load_passkeys().expect("begin load A");
    let t_revoke_a = ws.begin_revoke_passkey("cred_a1").expect("begin revoke A");
    let t_pw_a = ws
        .begin_change_password(ChangePasswordRequest::new(
            "current-a",
            "new-strong-a",
            true,
        ))
        .expect("begin pw A");
    assert!(!format!("{t_pw_a:?}").contains("new-strong-a"));
    assert!(!format!("{t_pw_a:?}").contains("session_endpoint_a"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = AuthHttpClient::new();
    let (res_load_a, res_revoke_a, res_pw_a) = rt.block_on(async {
        tokio::join!(
            client.execute_load_passkeys(&t_load_a),
            client.execute_revoke_passkey(&t_revoke_a),
            client.execute_change_password(&t_pw_a),
        )
    });

    ws.configure_pat(&server_b.base_url, "session_endpoint_b")
        .expect("switch to endpoint B");

    assert!(ws.passkey_state().passkeys.is_empty());
    assert!(!ws.passkey_state().is_loading);
    assert!(ws.passkey_state().revoking_ids.is_empty());
    assert!(ws.passkey_state().status_message.is_none());
    assert!(ws.passkey_state().error_message.is_none());
    assert!(!ws.password_state().is_rotating);
    assert!(ws.password_state().last_rotated_at.is_none());
    assert!(ws.password_state().last_revoked_sessions.is_none());
    assert!(ws.password_state().status_message.is_none());
    assert!(ws.password_state().error_message.is_none());

    assert!(!ws.finish_load_passkeys(t_load_a, res_load_a));
    assert!(!ws.finish_revoke_passkey(t_revoke_a, res_revoke_a));
    assert!(ws.finish_change_password(t_pw_a, res_pw_a).is_none());
    assert!(ws.passkey_state().passkeys.is_empty());
    assert!(ws.password_state().last_rotated_at.is_none());

    let loaded_b = ws.load_passkeys().expect("load B");
    assert_eq!(loaded_b.len(), 1);
    assert_eq!(loaded_b[0].credential_id, "cred_b1");

    ws.logout_sync().expect("logout B");
    assert!(ws.passkey_state().passkeys.is_empty());
    assert!(ws.password_state().last_rotated_at.is_none());

    ws.configure_pat(&server_a.base_url, "session_endpoint_a_2")
        .expect("reconfigure A");
    ws.load_passkeys().expect("load A again");
    ws.change_password(ChangePasswordRequest::new(
        "current-a",
        "new-strong-a-2",
        true,
    ))
    .expect("rotate before lock");
    assert!(!ws.passkey_state().passkeys.is_empty());
    assert!(ws.password_state().last_rotated_at.is_some());

    let t_load_before_lock = ws.begin_load_passkeys().expect("begin load before lock");
    let t_pw_before_lock = ws
        .begin_change_password(ChangePasswordRequest::new(
            "current-a",
            "new-strong-a-3",
            false,
        ))
        .expect("begin pw before lock");
    let (res_load_locked, res_pw_locked) = rt.block_on(async {
        tokio::join!(
            client.execute_load_passkeys(&t_load_before_lock),
            client.execute_change_password(&t_pw_before_lock),
        )
    });

    ws.lock_app().expect("lock app");
    assert!(ws.passkey_state().passkeys.is_empty());
    assert!(!ws.passkey_state().is_loading);
    assert!(!ws.password_state().is_rotating);
    assert!(ws.password_state().last_rotated_at.is_none());
    assert!(ws.password_state().status_message.is_none());

    assert!(!ws.finish_load_passkeys(t_load_before_lock, res_load_locked));
    assert!(
        ws.finish_change_password(t_pw_before_lock, res_pw_locked)
            .is_none()
    );
    assert!(ws.passkey_state().passkeys.is_empty());
    assert!(ws.password_state().last_rotated_at.is_none());

    let openapi = include_str!("../../../../specs/openapi.yaml");
    assert!(openapi.contains("/v1/auth/passkeys:"));
    assert!(openapi.contains("/v1/auth/passkeys/{id}:"));
    assert!(openapi.contains("/v1/auth/password:"));
}

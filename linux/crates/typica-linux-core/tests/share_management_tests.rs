use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use typica_keymap::{CommandId, KeyCode, KeyEvent, KeymapMode, Modifiers};
use typica_linux_core::{
    CreatePublicShareRequest, ImeCoordinator, InMemoryImeSwitcher, InMemoryKeyring, KeyController,
    LinuxCoreError, LinuxItemCreate, LinuxItemPatch, LinuxWorkspaceState, PublicShareRecord,
    SecretKeyring, ShareExpiryPreset, ShareHttpClient, create_share, list_shares, lookup_command,
    rank_commands, resolve_share_url, revoke_share,
};
use typica_model::ItemKind;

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

fn mock_sync_push_applied(body: &str, seq_counter: &AtomicU64) -> MockHttpResponse {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("sync push json");
    let mutations = parsed["mutations"].as_array().expect("mutations array");
    let mut results = Vec::with_capacity(mutations.len());
    let mut latest_seq = seq_counter.load(Ordering::SeqCst);
    for m in mutations {
        let seq = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
        latest_seq = latest_seq.max(seq);
        results.push(serde_json::json!({
            "client_mutation_id": m["client_mutation_id"],
            "status": "applied",
            "replayed": false,
            "entity_type": m["entity_type"],
            "entity_id": m["entity_id"].as_str().unwrap_or(""),
            "op": m["op"],
            "seq": seq,
            "revision": m["base_revision"].as_u64().unwrap_or(0) + 1
        }));
    }
    MockHttpResponse::json(
        200,
        serde_json::json!({
            "results": results,
            "conflicts": [],
            "latest_seq": latest_seq
        })
        .to_string(),
    )
}

#[test]
fn share_client_endpoint_validation_url_resolution_and_token_redaction() {
    assert_eq!(
        resolve_share_url("https://notes.example.com/", "/s/alpha-1", "alpha-1")
            .expect("relative url"),
        "https://notes.example.com/s/alpha-1"
    );
    assert_eq!(
        resolve_share_url("http://127.0.0.1:8787/", "", "slug with space")
            .expect("fallback slug url"),
        "http://127.0.0.1:8787/s/slug%20with%20space"
    );
    assert_eq!(
        resolve_share_url(
            "https://notes.example.com",
            "https://cdn.example.com/s/custom-9",
            "custom-9"
        )
        .expect("absolute https url"),
        "https://cdn.example.com/s/custom-9"
    );
    assert!(matches!(
        resolve_share_url("http://notes.example.com", "/s/alpha-1", "alpha-1"),
        Err(LinuxCoreError::InvalidInput(_))
    ));
    assert!(matches!(
        resolve_share_url(
            "https://notes.example.com",
            "http://notes.example.com/s/alpha-1",
            "alpha-1"
        ),
        Err(LinuxCoreError::InvalidInput(_))
    ));

    let secret_token = "pat_super_secret_bearer_999";
    let server = MockServer::start(move |req| {
        let tok = secret_token.to_string();
        async move {
            if req.method == "GET" && req.target.starts_with("/v1/shares") {
                return MockHttpResponse::json(
                    200,
                    r#"{"shares":[{"slug":"pub-1","item_id":"item-1","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/pub-1"}]}"#,
                );
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).expect("valid create json");
                if parsed.get("slug").and_then(|v| v.as_str()) == Some("taken-slug") {
                    return MockHttpResponse::json(
                        409,
                        format!("{{\"error\":\"Share slug already exists ({tok})\"}}"),
                    );
                }
                return MockHttpResponse::json(
                    201,
                    r#"{"slug":"created-1","item_id":"item-1","has_password":true,"expires_at":1735689600000,"allow_download":false,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/created-1"}"#,
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/created-1" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"created-1","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Share not found"}"#)
        }
    });

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    rt.block_on(async {
        assert!(matches!(
            list_shares("http://notes.example.com", secret_token, Some("item-1")).await,
            Err(LinuxCoreError::InvalidInput(_))
        ));

        let listed = list_shares(&server.base_url, secret_token, Some("item-1"))
            .await
            .expect("list shares");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].slug, "pub-1");

        let mut bad_slug_req = CreatePublicShareRequest::new("item-1");
        bad_slug_req.slug = Some("ab".to_string());
        assert!(matches!(
            create_share(&server.base_url, secret_token, &bad_slug_req).await,
            Err(LinuxCoreError::InvalidInput(_))
        ));

        let mut both_expiry = CreatePublicShareRequest::new("item-1");
        both_expiry.expires_in_seconds = Some(60);
        both_expiry.expires_at = Some(1_735_689_600_000);
        assert!(matches!(
            create_share(&server.base_url, secret_token, &both_expiry).await,
            Err(LinuxCoreError::InvalidInput(_))
        ));

        let mut conflict_req = CreatePublicShareRequest::new("item-1");
        conflict_req.slug = Some("taken-slug".to_string());
        let conflict_err = create_share(&server.base_url, secret_token, &conflict_req)
            .await
            .expect_err("409 conflict");
        let conflict_msg = conflict_err.to_string();
        assert!(matches!(
            conflict_err,
            LinuxCoreError::Http { status: 409, .. }
        ));
        assert!(!conflict_msg.contains(secret_token));
        assert!(conflict_msg.contains("[REDACTED]"));

        let mut ok_req = CreatePublicShareRequest::new("item-1");
        ok_req.slug = Some("created-1".to_string());
        ok_req.password = Some("pw123".to_string());
        ok_req.expires_in_seconds = Some(86_400);
        ok_req.allow_download = false;
        let created = create_share(&server.base_url, secret_token, &ok_req)
            .await
            .expect("create share");
        assert_eq!(created.slug, "created-1");
        assert!(created.has_password);
        assert!(!created.allow_download);

        let revoked = revoke_share(&server.base_url, secret_token, "created-1")
            .await
            .expect("revoke share");
        assert!(revoked.ok);
        assert_eq!(revoked.slug, "created-1");
    });

    let recorded = server.requests();
    assert!(
        recorded
            .iter()
            .all(|r| { r.authorization.as_deref() == Some("Bearer pat_super_secret_bearer_999") })
    );
}

#[test]
fn workspace_share_lifecycle_blocks_e2ee_v1_and_wires_item_share_command() {
    let (_dir, mut ws) = make_workspace();
    ws.setup_vault("vault-share-pass").expect("setup vault");
    let vault_folder = ws.create_folder("Vault", None, true).expect("vault folder");
    let public_note = ws
        .create_item(LinuxItemCreate {
            title: "Public Spec".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Shareable markdown".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create public note");
    let vault_note = ws
        .create_item(LinuxItemCreate {
            title: "Private Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Top secret".to_string()),
            folder_id: Some(vault_folder.id.clone()),
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");

    let public_id = public_note.item.id.clone();
    let vault_id = vault_note.item.id.clone();
    let sync_seq = Arc::new(AtomicU64::new(0));

    let server = MockServer::start(move |req| {
        let pid = public_id.clone();
        let sync_seq = sync_seq.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &sync_seq);
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={pid}") {
                let body = format!(
                    r#"{{"shares":[{{"slug":"existing-1","item_id":"{pid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/existing-1"}},{{"slug":"revoked-old","item_id":"{pid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603100000,"revoked_at":1735603150000,"share_url":"/s/revoked-old"}}]}}"#
                );
                return MockHttpResponse::json(200, body);
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                let payload: serde_json::Value =
                    serde_json::from_str(&req.body).expect("create payload");
                assert_eq!(payload["item_id"], pid);
                assert_eq!(payload["slug"], "new-slug-7");
                assert_eq!(payload["password"], "pw1234");
                assert_eq!(payload["expires_in_seconds"], 86_400);
                assert_eq!(payload["allow_download"], false);
                let body = format!(
                    r#"{{"slug":"new-slug-7","item_id":"{pid}","has_password":true,"expires_at":1735689600000,"allow_download":false,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/new-slug-7"}}"#
                );
                return MockHttpResponse::json(201, body);
            }
            if req.method == "DELETE" && req.target == "/v1/shares/new-slug-7" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"new-slug-7","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, r#"{"error":"Not found"}"#)
        }
    });

    let unauth_err = ws.load_shares_for_item(&public_note.item.id);
    assert!(matches!(unauth_err, Err(LinuxCoreError::Auth(_))));
    assert!(ws.share_state().error_message.is_some());
    assert!(server.requests().is_empty());

    ws.configure_pat(&server.base_url, "pat_workspace_share")
        .expect("configure pat");

    let active = ws
        .load_shares_for_item(&public_note.item.id)
        .expect("load active shares");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].slug, "existing-1");
    assert!(ws.share_state().error_message.is_none());

    ws.share_state_mut().custom_slug = "new-slug-7".to_string();
    ws.share_state_mut().password = "pw1234".to_string();
    ws.share_state_mut().expiry_preset = ShareExpiryPreset::TwentyFourHours;
    ws.share_state_mut().allow_download = false;

    let created = ws
        .create_share_from_inputs(&public_note.item.id)
        .expect("create share from inputs");
    assert_eq!(created.slug, "new-slug-7");
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["new-slug-7", "existing-1"]
    );
    assert!(ws.share_state().custom_slug.is_empty());
    assert!(ws.share_state().password.is_empty());

    let copied = ws.copy_share_link(&created).expect("copy share link");
    assert_eq!(copied, format!("{}/s/new-slug-7", server.base_url));
    assert_eq!(
        ws.share_state().last_copied_share_url.as_deref(),
        Some(copied.as_str())
    );

    ws.revoke_share("new-slug-7").expect("revoke share");
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["existing-1"]
    );

    let req_count_before_vault = server.requests().len();
    let blocked_load = ws.load_shares_for_item(&vault_id);
    assert!(matches!(
        blocked_load,
        Err(LinuxCoreError::VaultItemNotShareable)
    ));
    assert!(ws.share_state().is_vault_blocked);
    assert!(ws.share_state().active_shares.is_empty());

    let blocked_create =
        ws.create_share_for_item(&vault_id, CreatePublicShareRequest::new(vault_id.clone()));
    assert!(matches!(
        blocked_create,
        Err(LinuxCoreError::VaultItemNotShareable)
    ));
    assert_eq!(server.requests().len(), req_count_before_vault);

    let ranked = rank_commands("item.share");
    assert!(!ranked.is_empty());
    assert_eq!(ranked[0].descriptor.id, CommandId::ItemShare);
    assert_eq!(
        lookup_command("item.share").map(|d| d.id),
        Some(CommandId::ItemShare)
    );

    let switcher = Arc::new(InMemoryImeSwitcher::ascii_only("keyboard-us"));
    let mut key_ctrl = KeyController::new(KeymapMode::Default, ImeCoordinator::new(switcher));
    key_ctrl
        .set_overrides_json(
            r#"{"presets":{"default":{"bindings":[{"keys":"Ctrl+Shift+S","command":"item.share"}]}}}"#,
        )
        .expect("set share keybinding override");
    let dispatch_key = key_ctrl.handle_key(KeyEvent::new(
        KeyCode::Char('S'),
        Modifiers {
            ctrl: true,
            shift: true,
            alt: false,
            meta: false,
        },
    ));
    assert_eq!(dispatch_key.commands.len(), 1);
    assert_eq!(dispatch_key.commands[0].command, CommandId::ItemShare);

    ws.select_item(Some(&public_note.item.id))
        .expect("select public note");
    assert!(
        ws.dispatch_command(CommandId::ItemShare)
            .expect("dispatch item.share")
    );
    assert!(ws.layout().is_share_sheet_open);
    assert!(!ws.share_state().is_vault_blocked);
    ws.close_share_sheet();
    assert!(!ws.layout().is_share_sheet_open);
}

#[test]
fn per_slug_revoke_tracking_handles_concurrent_successes_and_failures() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Concurrent Revoke".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let item_id = note.item.id.clone();
    let server = MockServer::start(move |req| {
        let iid = item_id.clone();
        async move {
            if req.method == "GET" && req.target.starts_with("/v1/shares") {
                let shares: Vec<PublicShareRecord> =
                    ["slug-alpha", "slug-beta", "slug-gamma", "slug-delta"]
                        .iter()
                        .enumerate()
                        .map(|(i, slug)| PublicShareRecord {
                            slug: (*slug).to_string(),
                            item_id: iid.clone(),
                            has_password: false,
                            expires_at: None,
                            allow_download: true,
                            created_at: 1_735_603_100_000 + (i as i64) * 1000,
                            revoked_at: None,
                            share_url: format!("/s/{slug}"),
                        })
                        .collect();
                return MockHttpResponse::json(
                    200,
                    serde_json::json!({ "shares": shares }).to_string(),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/slug-gamma" {
                return MockHttpResponse::json(500, r#"{"error":"Failed to revoke gamma"}"#);
            }
            if req.method == "DELETE" && req.target.starts_with("/v1/shares/") {
                let slug = req.target.trim_start_matches("/v1/shares/");
                return MockHttpResponse::json(
                    200,
                    serde_json::json!({
                        "ok": true,
                        "slug": slug,
                        "revoked_at": 1_735_603_500_000i64
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_concurrent_revoke")
        .expect("configure pat");
    ws.load_shares_for_item(&note.item.id).expect("load shares");
    assert_eq!(ws.share_state().active_shares.len(), 4);

    let t_alpha = ws.begin_revoke_share("slug-alpha").expect("begin alpha");
    assert_eq!(
        ws.share_state().revoking_slugs,
        BTreeSet::from(["slug-alpha".to_string()])
    );
    let t_beta = ws.begin_revoke_share("slug-beta").expect("begin beta");
    assert_eq!(
        ws.share_state().revoking_slugs,
        BTreeSet::from(["slug-alpha".to_string(), "slug-beta".to_string()])
    );
    assert!(!format!("{t_alpha:?}").contains("pat_concurrent_revoke"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = ShareHttpClient::new();
    let (res_alpha, res_beta) = rt.block_on(async {
        tokio::join!(
            client.execute_revoke(&t_alpha),
            client.execute_revoke(&t_beta)
        )
    });

    assert!(ws.finish_revoke_share(t_alpha, res_alpha));
    assert_eq!(
        ws.share_state().revoking_slugs,
        BTreeSet::from(["slug-beta".to_string()])
    );
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["slug-beta", "slug-gamma", "slug-delta"]
    );

    assert!(ws.finish_revoke_share(t_beta, res_beta));
    assert!(ws.share_state().revoking_slugs.is_empty());
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["slug-gamma", "slug-delta"]
    );

    let t_gamma = ws.begin_revoke_share("slug-gamma").expect("begin gamma");
    let t_delta = ws.begin_revoke_share("slug-delta").expect("begin delta");
    assert_eq!(
        ws.share_state().revoking_slugs,
        BTreeSet::from(["slug-gamma".to_string(), "slug-delta".to_string()])
    );

    let (res_gamma, res_delta) = rt.block_on(async {
        tokio::join!(
            client.execute_revoke(&t_gamma),
            client.execute_revoke(&t_delta)
        )
    });

    assert!(!ws.finish_revoke_share(t_gamma, res_gamma));
    assert_eq!(
        ws.share_state().revoking_slugs,
        BTreeSet::from(["slug-delta".to_string()])
    );
    assert!(
        ws.share_state()
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("Failed to revoke gamma")
    );
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["slug-gamma", "slug-delta"]
    );

    assert!(ws.finish_revoke_share(t_delta, res_delta));
    assert!(ws.share_state().revoking_slugs.is_empty());
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["slug-gamma"]
    );
}

#[test]
fn stale_load_invalidation_on_item_switch_create_and_revoke() {
    let (_dir, mut ws) = make_workspace();
    let item_a = ws
        .create_item(LinuxItemCreate {
            title: "Item A".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Alpha".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create A");
    let item_b = ws
        .create_item(LinuxItemCreate {
            title: "Item B".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Beta".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create B");

    let id_a = item_a.item.id.clone();
    let id_b = item_b.item.id.clone();
    let fail_a = Arc::new(Mutex::new(false));
    let fail_a_ref = fail_a.clone();
    let sync_seq = Arc::new(AtomicU64::new(0));

    let server = MockServer::start(move |req| {
        let a = id_a.clone();
        let b = id_b.clone();
        let fail_flag = *fail_a_ref.lock().expect("fail lock");
        let sync_seq = sync_seq.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &sync_seq);
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={a}") {
                if fail_flag {
                    return MockHttpResponse::json(503, r#"{"error":"A failed"}"#);
                }
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"stale-a","item_id":"{a}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/stale-a"}}]}}"#
                    ),
                );
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={b}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"fresh-b","item_id":"{b}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603250000,"revoked_at":null,"share_url":"/s/fresh-b"}}]}}"#
                    ),
                );
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"created-during-load","item_id":"{a}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/created-during-load"}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/created-during-load" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"created-during-load","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_stale_test")
        .expect("configure pat");

    ws.select_item(Some(&item_a.item.id)).expect("select A");
    let ticket_a = ws.begin_load_shares(&item_a.item.id).expect("begin load A");
    assert!(ws.share_state().is_loading);

    ws.select_item(Some(&item_b.item.id)).expect("select B");
    assert!(!ws.share_state().is_loading);
    assert!(ws.share_state().error_message.is_none());

    let ticket_b = ws.begin_load_shares(&item_b.item.id).expect("begin load B");
    assert!(ws.share_state().is_loading);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = ShareHttpClient::new();
    let (res_a, res_b) = rt.block_on(async {
        tokio::join!(
            client.execute_load(&ticket_a),
            client.execute_load(&ticket_b)
        )
    });

    assert!(!ws.finish_load_shares(ticket_a, res_a));
    assert!(ws.share_state().is_loading);
    assert!(ws.share_state().active_shares.is_empty());
    assert!(ws.share_state().error_message.is_none());

    assert!(ws.finish_load_shares(ticket_b, res_b));
    assert!(!ws.share_state().is_loading);
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(ws.share_state().active_shares[0].slug, "fresh-b");

    *fail_a.lock().expect("fail lock") = true;
    let ticket_a_fail = ws
        .begin_load_shares(&item_a.item.id)
        .expect("begin failing A");
    ws.select_item(Some(&item_b.item.id))
        .expect("switch back to B");
    let ticket_b2 = ws.begin_load_shares(&item_b.item.id).expect("begin B2");
    let (res_a_fail, res_b2) = rt.block_on(async {
        tokio::join!(
            client.execute_load(&ticket_a_fail),
            client.execute_load(&ticket_b2)
        )
    });
    assert!(ws.finish_load_shares(ticket_b2, res_b2));
    assert!(!ws.finish_load_shares(ticket_a_fail, res_a_fail));
    assert!(ws.share_state().error_message.is_none());
    assert_eq!(ws.share_state().active_shares[0].slug, "fresh-b");

    *fail_a.lock().expect("fail lock") = false;
    ws.select_item(Some(&item_a.item.id)).expect("select A");
    let stale_load_1 = ws.begin_load_shares(&item_a.item.id).expect("begin load 1");
    assert!(ws.share_state().is_loading);

    let created = ws
        .create_share_for_item(
            &item_a.item.id,
            CreatePublicShareRequest::new(item_a.item.id.clone()),
        )
        .expect("create invalidates load");
    assert!(!ws.share_state().is_loading);
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(ws.share_state().active_shares[0].slug, created.slug);

    let stale_res_1 = rt.block_on(client.execute_load(&stale_load_1));
    assert!(!ws.finish_load_shares(stale_load_1, stale_res_1));
    assert!(!ws.share_state().is_loading);
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(
        ws.share_state().active_shares[0].slug,
        "created-during-load"
    );

    let stale_load_2 = ws.begin_load_shares(&item_a.item.id).expect("begin load 2");
    assert!(ws.share_state().is_loading);
    ws.revoke_share("created-during-load")
        .expect("revoke invalidates load");
    assert!(!ws.share_state().is_loading);
    assert!(ws.share_state().active_shares.is_empty());

    let stale_res_2 = rt.block_on(client.execute_load(&stale_load_2));
    assert!(!ws.finish_load_shares(stale_load_2, stale_res_2));
    assert!(!ws.share_state().is_loading);
    assert!(ws.share_state().active_shares.is_empty());

    let in_flight_create = ws
        .begin_create_share(
            &item_a.item.id,
            CreatePublicShareRequest::new(item_a.item.id.clone()),
        )
        .expect("begin create");
    assert!(ws.share_state().is_submitting);
    ws.select_item(Some(&item_b.item.id)).expect("switch to B");
    assert!(!ws.share_state().is_submitting);
    let late_created = rt.block_on(client.execute_create(&in_flight_create));
    assert!(
        ws.finish_create_share(in_flight_create, late_created)
            .is_none()
    );
    assert!(ws.share_state().active_shares.is_empty());
    assert!(ws.share_state().status_message.is_none());
}

#[test]
fn share_commits_dirty_draft_and_resets_on_delete_or_logout_and_matches_openapi() {
    let openapi = include_str!("../../../../specs/openapi.yaml");
    assert!(openapi.contains("/v1/shares:"));
    assert!(openapi.contains("/v1/shares/{slug}:"));

    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Original Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Original Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let item_id = note.item.id.clone();
    let sync_seq = Arc::new(AtomicU64::new(0));
    let server = MockServer::start(move |req| {
        let iid = item_id.clone();
        let sync_seq = sync_seq.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &sync_seq);
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"dirty-commit-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/dirty-commit-1"}}"#
                    ),
                );
            }
            if req.method == "POST" && req.target == "/v1/auth/logout" {
                return MockHttpResponse::json(200, r#"{"ok":true}"#);
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_draft_commit")
        .expect("configure pat");
    ws.select_item(Some(&note.item.id)).expect("select note");
    ws.layout_mut().draft.title_draft = "Saved Before Share".to_string();
    ws.layout_mut().draft.content_draft = "Updated Content".to_string();
    assert!(ws.layout().draft.is_dirty());

    ws.dispatch_command(CommandId::ItemShare)
        .expect("open share sheet");
    assert!(ws.layout().is_share_sheet_open);
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(
        ws.get_item(&note.item.id)
            .expect("get item")
            .expect("exists")
            .item
            .title,
        "Saved Before Share"
    );

    let created = ws
        .create_share_for_item(
            &note.item.id,
            CreatePublicShareRequest::new(note.item.id.clone()),
        )
        .expect("create share");
    assert_eq!(created.slug, "dirty-commit-1");
    assert_eq!(ws.share_state().active_shares.len(), 1);

    ws.logout_sync().expect("logout sync");
    assert!(!ws.layout().is_share_sheet_open);
    assert!(ws.share_state().active_shares.is_empty());
    assert!(ws.share_state().active_item_id.is_none());

    ws.configure_pat(&server.base_url, "pat_draft_commit_2")
        .expect("configure pat 2");
    ws.select_item(Some(&note.item.id)).expect("select note");
    ws.open_share_sheet().expect("open share sheet");
    assert!(ws.layout().is_share_sheet_open);
    ws.delete_item(&note.item.id, false, "owner")
        .expect("delete item");
    assert!(!ws.layout().is_share_sheet_open);
    assert!(ws.share_state().active_item_id.is_none());
}

#[derive(Debug, Clone)]
struct ServerItemSnapshot {
    title: String,
    content_inline: Option<String>,
    revision: u64,
}

#[test]
fn create_share_syncs_new_and_edited_item_before_sharing_including_ticket_api() {
    let (_dir, mut ws) = make_workspace();
    ws.setup_vault("vault-sync-order-pass")
        .expect("setup vault");
    let vault_note = ws
        .create_item(LinuxItemCreate {
            title: "Encrypted Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Cipher".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create vault note");

    let server_items: Arc<Mutex<HashMap<String, ServerItemSnapshot>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let shared_snapshots: Arc<Mutex<Vec<(String, ServerItemSnapshot)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let force_conflict = Arc::new(Mutex::new(false));
    let sync_seq = Arc::new(AtomicU64::new(0));

    let items_ref = server_items.clone();
    let snapshots_ref = shared_snapshots.clone();
    let conflict_ref = force_conflict.clone();
    let seq_ref = sync_seq.clone();

    let server = MockServer::start(move |req| {
        let items_map = items_ref.clone();
        let snaps = snapshots_ref.clone();
        let conflict_flag = *conflict_ref.lock().expect("conflict flag");
        let seq_counter = seq_ref.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).expect("sync push json");
                let mutations = parsed["mutations"].as_array().expect("mutations");
                if conflict_flag {
                    let mut results = Vec::new();
                    for m in mutations {
                        results.push(serde_json::json!({
                            "client_mutation_id": m["client_mutation_id"],
                            "status": "conflict",
                            "replayed": false,
                            "entity_type": m["entity_type"],
                            "entity_id": m["entity_id"].as_str().unwrap_or(""),
                            "op": m["op"],
                            "base_revision": m["base_revision"],
                            "current_revision": 99
                        }));
                    }
                    return MockHttpResponse::json(
                        409,
                        serde_json::json!({
                            "results": results,
                            "conflicts": [],
                            "latest_seq": seq_counter.load(Ordering::SeqCst)
                        })
                        .to_string(),
                    );
                }
                let mut results = Vec::with_capacity(mutations.len());
                let mut latest_seq = seq_counter.load(Ordering::SeqCst);
                let mut store = items_map.lock().expect("server items lock");
                for m in mutations {
                    let seq = seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    latest_seq = latest_seq.max(seq);
                    let entity_id = m["entity_id"].as_str().unwrap_or("").to_string();
                    let next_rev = if m["entity_type"] == "item" {
                        let prev_rev = store.get(&entity_id).map_or(0, |s| s.revision);
                        let rev = prev_rev + 1;
                        let title = m["data"]["title"].as_str().unwrap_or("").to_string();
                        let content_inline =
                            m["data"]["content_inline"].as_str().map(str::to_string);
                        store.insert(
                            entity_id.clone(),
                            ServerItemSnapshot {
                                title,
                                content_inline,
                                revision: rev,
                            },
                        );
                        rev
                    } else {
                        1
                    };
                    results.push(serde_json::json!({
                        "client_mutation_id": m["client_mutation_id"],
                        "status": "applied",
                        "replayed": false,
                        "entity_type": m["entity_type"],
                        "entity_id": entity_id,
                        "op": m["op"],
                        "seq": seq,
                        "revision": next_rev
                    }));
                }
                return MockHttpResponse::json(
                    200,
                    serde_json::json!({
                        "results": results,
                        "conflicts": [],
                        "latest_seq": latest_seq
                    })
                    .to_string(),
                );
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                let payload: serde_json::Value =
                    serde_json::from_str(&req.body).expect("create share json");
                let item_id = payload["item_id"].as_str().unwrap_or("").to_string();
                let store = items_map.lock().expect("server items lock");
                let Some(snapshot) = store.get(&item_id).cloned() else {
                    return MockHttpResponse::json(404, r#"{"error":"Item not found"}"#);
                };
                drop(store);
                let slug = payload["slug"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("slug-rev-{}", snapshot.revision));
                snaps
                    .lock()
                    .expect("snaps lock")
                    .push((slug.clone(), snapshot));
                return MockHttpResponse::json(
                    201,
                    serde_json::json!({
                        "slug": slug,
                        "item_id": item_id,
                        "has_password": false,
                        "expires_at": null,
                        "allow_download": true,
                        "created_at": 1_735_603_300_000i64,
                        "revoked_at": null,
                        "share_url": format!("/s/{slug}")
                    })
                    .to_string(),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_sync_before_share")
        .expect("configure pat");

    let new_note = ws
        .create_item(LinuxItemCreate {
            title: "Unsynced New Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Initial unsynced body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create new note");
    assert!(ws.outbox_pending() >= 1);

    let mut req_new = CreatePublicShareRequest::new(new_note.item.id.clone());
    req_new.slug = Some("share-new-note".to_string());
    let created_new = ws
        .create_share_for_item(&new_note.item.id, req_new)
        .expect("create share pushes new item first");
    assert_eq!(created_new.slug, "share-new-note");
    assert_eq!(ws.outbox_pending(), 0);

    ws.select_item(Some(&new_note.item.id))
        .expect("select new note");
    ws.layout_mut().draft.title_draft = "Edited Draft Title".to_string();
    ws.layout_mut().draft.content_draft = "Edited Draft Body".to_string();
    ws.share_state_mut().custom_slug = "share-edited-inputs".to_string();
    let created_inputs = ws
        .create_share_from_inputs(&new_note.item.id)
        .expect("create share from inputs pushes edited draft");
    assert_eq!(created_inputs.slug, "share-edited-inputs");
    assert_eq!(ws.outbox_pending(), 0);

    ws.layout_mut().draft.title_draft = "Ticket API Title".to_string();
    ws.layout_mut().draft.content_draft = "Ticket API Body".to_string();
    let mut req_ticket = CreatePublicShareRequest::new(new_note.item.id.clone());
    req_ticket.slug = Some("share-ticket-api".to_string());
    let ticket = ws
        .begin_create_share(&new_note.item.id, req_ticket)
        .expect("begin ticket");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = ShareHttpClient::new();
    let ticket_res = rt.block_on(client.execute_create(&ticket));
    let created_ticket = ws
        .finish_create_share(ticket, ticket_res)
        .expect("finish ticket");
    assert_eq!(created_ticket.slug, "share-ticket-api");
    assert_eq!(ws.outbox_pending(), 0);

    let snaps = shared_snapshots.lock().expect("snaps lock").clone();
    assert_eq!(snaps.len(), 3);
    assert_eq!(snaps[0].0, "share-new-note");
    assert_eq!(snaps[0].1.title, "Unsynced New Note");
    assert_eq!(
        snaps[0].1.content_inline.as_deref(),
        Some("Initial unsynced body")
    );
    assert_eq!(snaps[1].0, "share-edited-inputs");
    assert_eq!(snaps[1].1.title, "Edited Draft Title");
    assert_eq!(
        snaps[1].1.content_inline.as_deref(),
        Some("Edited Draft Body")
    );
    assert_eq!(snaps[2].0, "share-ticket-api");
    assert_eq!(snaps[2].1.title, "Ticket API Title");
    assert_eq!(
        snaps[2].1.content_inline.as_deref(),
        Some("Ticket API Body")
    );

    let reqs_before_vault = server.requests().len();
    let vault_err = ws.create_share_for_item(
        &vault_note.item.id,
        CreatePublicShareRequest::new(vault_note.item.id.clone()),
    );
    assert!(matches!(
        vault_err,
        Err(LinuxCoreError::VaultItemNotShareable)
    ));
    assert_eq!(server.requests().len(), reqs_before_vault);

    let current_rev = ws
        .get_item(&new_note.item.id)
        .expect("get item")
        .expect("exists")
        .item
        .revision;
    ws.patch_item(
        &new_note.item.id,
        LinuxItemPatch {
            base_revision: current_rev,
            title: Some("Conflicting Edit".to_string()),
            ..Default::default()
        },
        "owner",
    )
    .expect("patch item");
    *force_conflict.lock().expect("conflict flag") = true;
    let share_count_before_conflict = server
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/shares")
        .count();
    let mut conflict_req = CreatePublicShareRequest::new(new_note.item.id.clone());
    conflict_req.slug = Some("should-not-create".to_string());
    let conflict_err = ws.create_share_for_item(&new_note.item.id, conflict_req);
    assert!(matches!(conflict_err, Err(LinuxCoreError::Conflict(_))));
    let share_count_after_conflict = server
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.target == "/v1/shares")
        .count();
    assert_eq!(share_count_after_conflict, share_count_before_conflict);
}

#[test]
fn dispatch_command_keeps_command_palette_open_for_palette_open_commands() {
    let (_dir, mut ws) = make_workspace();
    assert!(!ws.layout().is_command_palette_open);

    assert!(
        ws.dispatch_command(CommandId::NavCommandPalette)
            .expect("dispatch NavCommandPalette")
    );
    assert!(ws.layout().is_command_palette_open);

    assert!(
        ws.dispatch_command(CommandId::NavToggleInspector)
            .expect("dispatch NavToggleInspector")
    );
    assert!(!ws.layout().is_command_palette_open);

    assert!(
        ws.dispatch_command(CommandId::NavQuickOpen)
            .expect("dispatch NavQuickOpen")
    );
    assert!(ws.layout().is_command_palette_open);

    assert!(
        ws.dispatch_command(CommandId::ItemSave)
            .expect("dispatch ItemSave")
    );
    assert!(!ws.layout().is_command_palette_open);
}

#[test]
fn copy_share_link_uses_active_sync_endpoint_after_logout_from_previous_endpoint() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Endpoint Switch Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let server_a = MockServer::start(move |req| async move {
        if req.method == "POST" && req.target == "/v1/auth/logout" {
            return MockHttpResponse::json(200, r#"{"ok":true}"#);
        }
        MockHttpResponse::json(
            500,
            r#"{"error":"Endpoint A should not receive share calls"}"#,
        )
    });

    let item_id = note.item.id.clone();
    let sync_seq_b = Arc::new(AtomicU64::new(0));
    let server_b = MockServer::start(move |req| {
        let iid = item_id.clone();
        let sync_seq_b = sync_seq_b.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &sync_seq_b);
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"endpoint-b-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/endpoint-b-1"}}"#
                    ),
                );
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"endpoint-b-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/endpoint-b-1"}}]}}"#
                    ),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server_a.base_url, "pat_endpoint_a")
        .expect("configure pat A");
    ws.logout_sync().expect("logout A");
    assert_eq!(ws.auth_endpoint_url(), Some(server_a.base_url.as_str()));

    ws.configure_sync(&server_b.base_url, Some("bearer_endpoint_b".to_string()))
        .expect("configure sync B");

    let arbitrary_record = PublicShareRecord {
        slug: "direct-b".to_string(),
        item_id: note.item.id.clone(),
        has_password: false,
        expires_at: None,
        allow_download: true,
        created_at: 1_735_603_300_000,
        revoked_at: None,
        share_url: "/s/direct-b".to_string(),
    };
    assert_eq!(
        ws.resolve_share_url_for_record(&arbitrary_record)
            .expect("resolve direct record against endpoint B"),
        format!("{}/s/direct-b", server_b.base_url)
    );

    let created = ws
        .create_share_for_item(
            &note.item.id,
            CreatePublicShareRequest::new(note.item.id.clone()),
        )
        .expect("create share on endpoint B");
    assert_eq!(created.slug, "endpoint-b-1");

    let copied = ws.copy_share_link(&created).expect("copy share link");
    assert_eq!(copied, format!("{}/s/endpoint-b-1", server_b.base_url));
    assert_eq!(
        ws.share_state().last_copied_share_url.as_deref(),
        Some(copied.as_str())
    );

    let loaded = ws
        .load_shares_for_item(&note.item.id)
        .expect("load shares on endpoint B");
    assert_eq!(loaded.len(), 1);
    assert_eq!(
        ws.copy_share_link(&loaded[0])
            .expect("copy loaded share link"),
        format!("{}/s/endpoint-b-1", server_b.base_url)
    );

    assert!(
        server_a
            .requests()
            .iter()
            .all(|r| r.target == "/v1/auth/logout")
    );
    assert!(
        server_b
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.target == "/v1/shares")
    );
}

#[test]
fn configure_pat_endpoint_switch_resets_share_state_and_invalidates_inflight_tickets() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "PAT Switch Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let item_id = note.item.id.clone();
    let sync_seq_a = Arc::new(AtomicU64::new(0));
    let id_a = item_id.clone();
    let seq_a = sync_seq_a.clone();
    let server_a = MockServer::start(move |req| {
        let iid = id_a.clone();
        let seq = seq_a.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &seq);
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"slug-a-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/slug-a-1"}}]}}"#
                    ),
                );
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"created-a-2","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/created-a-2"}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/slug-a-1" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"slug-a-1","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    let id_b = item_id.clone();
    let server_b = MockServer::start(move |req| {
        let iid = id_b.clone();
        async move {
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"slug-b-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603500000,"revoked_at":null,"share_url":"/s/slug-b-1"}}]}}"#
                    ),
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server_a.base_url, "pat_a")
        .expect("configure pat A");
    ws.select_item(Some(&note.item.id)).expect("select note");
    ws.open_share_sheet().expect("open share sheet");
    let loaded_a = ws.load_shares_for_item(&note.item.id).expect("load A");
    assert_eq!(loaded_a.len(), 1);
    assert_eq!(loaded_a[0].slug, "slug-a-1");

    let copied_a = ws.copy_share_link(&loaded_a[0]).expect("copy link A");
    assert_eq!(copied_a, format!("{}/s/slug-a-1", server_a.base_url));

    ws.share_state_mut().custom_slug = "draft-slug".to_string();
    ws.share_state_mut().password = "draft-pw".to_string();
    ws.share_state_mut().expiry_preset = ShareExpiryPreset::SevenDays;
    ws.share_state_mut().allow_download = false;

    let t_load_a = ws.begin_load_shares(&note.item.id).expect("begin load A");
    let t_create_a = ws
        .begin_create_share(
            &note.item.id,
            CreatePublicShareRequest::new(note.item.id.clone()),
        )
        .expect("begin create A");
    let t_revoke_a = ws.begin_revoke_share("slug-a-1").expect("begin revoke A");
    assert!(ws.share_state().is_loading);
    assert!(ws.share_state().is_submitting);
    assert!(ws.share_state().revoking_slugs.contains("slug-a-1"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = ShareHttpClient::new();
    let (res_load_a, res_create_a, res_revoke_a) = rt.block_on(async {
        tokio::join!(
            client.execute_load(&t_load_a),
            client.execute_create(&t_create_a),
            client.execute_revoke(&t_revoke_a),
        )
    });

    ws.configure_pat(&server_b.base_url, "pat_b")
        .expect("configure pat B");

    assert!(!ws.layout().is_share_sheet_open);
    assert!(ws.share_state().active_item_id.is_none());
    assert!(ws.share_state().active_shares.is_empty());
    assert!(!ws.share_state().is_loading);
    assert!(!ws.share_state().is_submitting);
    assert!(ws.share_state().revoking_slugs.is_empty());
    assert!(ws.share_state().last_copied_share_url.is_none());
    assert!(ws.share_state().custom_slug.is_empty());
    assert!(ws.share_state().password.is_empty());
    assert_eq!(ws.share_state().expiry_preset, ShareExpiryPreset::Never);
    assert!(ws.share_state().allow_download);

    assert!(!ws.finish_load_shares(t_load_a, res_load_a));
    assert!(ws.finish_create_share(t_create_a, res_create_a).is_none());
    assert!(!ws.finish_revoke_share(t_revoke_a, res_revoke_a));
    assert!(ws.share_state().active_shares.is_empty());
    assert!(ws.share_state().error_message.is_none());

    let loaded_b = ws.load_shares_for_item(&note.item.id).expect("load B");
    assert_eq!(loaded_b.len(), 1);
    assert_eq!(loaded_b[0].slug, "slug-b-1");
    assert_eq!(
        ws.resolve_share_url_for_record(&loaded_b[0])
            .expect("resolve url on B"),
        format!("{}/s/slug-b-1", server_b.base_url)
    );

    ws.configure_pat(&format!("{}/", server_b.base_url), "pat_b_rotated")
        .expect("rotate pat on same endpoint B");
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(ws.share_state().active_shares[0].slug, "slug-b-1");
}

#[test]
fn begin_revoke_share_and_inflight_guards_reject_endpoint_mismatch_on_sync_reconfig() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "Sync Reconfig Guard Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let item_id = note.item.id.clone();
    let sync_seq_a = Arc::new(AtomicU64::new(0));
    let return_two_a = Arc::new(Mutex::new(false));
    let id_a = item_id.clone();
    let seq_a = sync_seq_a.clone();
    let two_a = return_two_a.clone();
    let server_a = MockServer::start(move |req| {
        let iid = id_a.clone();
        let seq = seq_a.clone();
        let include_second = *two_a.lock().expect("two_a lock");
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &seq);
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                let body = if include_second {
                    format!(
                        r#"{{"shares":[{{"slug":"slug-a","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/slug-a"}},{{"slug":"slug-a-extra","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603250000,"revoked_at":null,"share_url":"/s/slug-a-extra"}}]}}"#
                    )
                } else {
                    format!(
                        r#"{{"shares":[{{"slug":"slug-a","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/slug-a"}}]}}"#
                    )
                };
                return MockHttpResponse::json(200, body);
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"created-a","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/created-a"}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/slug-a" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"slug-a","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    let id_b = item_id.clone();
    let server_b = MockServer::start(move |req| {
        let iid = id_b.clone();
        async move {
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"slug-b","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603500000,"revoked_at":null,"share_url":"/s/slug-b"}}]}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/slug-b" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"slug-b","revoked_at":1735603600000}"#,
                );
            }
            MockHttpResponse::json(500, r#"{"error":"Unexpected request to B"}"#)
        }
    });

    ws.configure_sync(&server_a.base_url, Some("sync_tok_a".to_string()))
        .expect("configure sync A");
    ws.load_shares_for_item(&note.item.id).expect("load A");
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(ws.share_state().active_shares[0].slug, "slug-a");

    ws.configure_sync(&server_b.base_url, Some("sync_tok_b".to_string()))
        .expect("configure sync B");

    let begin_err = ws.begin_revoke_share("slug-a");
    assert!(matches!(begin_err, Err(LinuxCoreError::Conflict(_))));
    assert!(ws.share_state().error_message.is_some());
    assert!(ws.share_state().revoking_slugs.is_empty());

    let revoke_err = ws.revoke_share("slug-a");
    assert!(matches!(revoke_err, Err(LinuxCoreError::Conflict(_))));
    assert!(server_b.requests().iter().all(|r| r.method != "DELETE"));

    ws.configure_sync(&server_a.base_url, Some("sync_tok_a".to_string()))
        .expect("restore sync A");
    ws.load_shares_for_item(&note.item.id).expect("reload A");
    *return_two_a.lock().expect("two_a lock") = true;

    let inflight_load = ws.begin_load_shares(&note.item.id).expect("begin load A");
    let inflight_create = ws
        .begin_create_share(
            &note.item.id,
            CreatePublicShareRequest::new(note.item.id.clone()),
        )
        .expect("begin create A");
    let inflight_revoke = ws.begin_revoke_share("slug-a").expect("begin revoke A");
    assert!(ws.share_state().is_loading);
    assert!(ws.share_state().is_submitting);
    assert!(ws.share_state().revoking_slugs.contains("slug-a"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = ShareHttpClient::new();
    let (res_load, res_create, res_revoke) = rt.block_on(async {
        tokio::join!(
            client.execute_load(&inflight_load),
            client.execute_create(&inflight_create),
            client.execute_revoke(&inflight_revoke),
        )
    });

    ws.configure_sync(&server_b.base_url, Some("sync_tok_b".to_string()))
        .expect("switch sync B while in-flight");

    assert!(!ws.finish_load_shares(inflight_load, res_load));
    assert!(!ws.share_state().is_loading);
    assert!(
        ws.finish_create_share(inflight_create, res_create)
            .is_none()
    );
    assert!(!ws.share_state().is_submitting);
    assert!(!ws.finish_revoke_share(inflight_revoke, res_revoke));
    assert!(!ws.share_state().revoking_slugs.contains("slug-a"));
    assert_eq!(
        ws.share_state()
            .active_shares
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["slug-a"]
    );

    let loaded_b = ws.load_shares_for_item(&note.item.id).expect("load B");
    assert_eq!(loaded_b.len(), 1);
    assert_eq!(loaded_b[0].slug, "slug-b");
    let revoked_b = ws.revoke_share("slug-b").expect("revoke B");
    assert!(revoked_b.ok);
    assert!(ws.share_state().active_shares.is_empty());
}

#[test]
fn all_shares_tracks_active_revoked_and_expired_links_across_load_create_and_revoke() {
    let (_dir, mut ws) = make_workspace();
    let note = ws
        .create_item(LinuxItemCreate {
            title: "All Shares Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect("create note");

    let item_id = note.item.id.clone();
    let sync_seq = Arc::new(AtomicU64::new(0));
    let server = MockServer::start(move |req| {
        let iid = item_id.clone();
        let sync_seq = sync_seq.clone();
        async move {
            if req.method == "POST" && req.target == "/v1/sync/push" {
                return mock_sync_push_applied(&req.body, &sync_seq);
            }
            if req.method == "GET" && req.target == format!("/v1/shares?item_id={iid}") {
                return MockHttpResponse::json(
                    200,
                    format!(
                        r#"{{"shares":[{{"slug":"live-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/live-1"}},{{"slug":"revoked-1","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603100000,"revoked_at":1735603150000,"share_url":"/s/revoked-1"}},{{"slug":"expired-1","item_id":"{iid}","has_password":true,"expires_at":1700000000000,"allow_download":false,"created_at":1699000000000,"revoked_at":null,"share_url":"/s/expired-1"}}]}}"#
                    ),
                );
            }
            if req.method == "POST" && req.target == "/v1/shares" {
                return MockHttpResponse::json(
                    201,
                    format!(
                        r#"{{"slug":"new-live-2","item_id":"{iid}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/new-live-2"}}"#
                    ),
                );
            }
            if req.method == "DELETE" && req.target == "/v1/shares/new-live-2" {
                return MockHttpResponse::json(
                    200,
                    r#"{"ok":true,"slug":"new-live-2","revoked_at":1735603400000}"#,
                );
            }
            MockHttpResponse::json(404, "{}")
        }
    });

    ws.configure_pat(&server.base_url, "pat_all_shares")
        .expect("configure pat");
    let active = ws.load_shares_for_item(&note.item.id).expect("load shares");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].slug, "live-1");
    assert_eq!(ws.share_state().all_shares.len(), 3);

    let now = typica_linux_core::current_share_epoch_ms();
    assert_eq!(ws.share_state().all_shares[0].status_label(now), "Active");
    assert_eq!(ws.share_state().all_shares[1].status_label(now), "Revoked");
    assert_eq!(ws.share_state().all_shares[2].status_label(now), "Expired");
    assert_eq!(ShareExpiryPreset::all().len(), 5);

    let created = ws
        .create_share_for_item(
            &note.item.id,
            CreatePublicShareRequest::new(note.item.id.clone()),
        )
        .expect("create share");
    assert_eq!(created.slug, "new-live-2");
    assert_eq!(ws.share_state().active_shares.len(), 2);
    assert_eq!(ws.share_state().all_shares.len(), 4);

    ws.revoke_share("new-live-2").expect("revoke new-live-2");
    assert_eq!(ws.share_state().active_shares.len(), 1);
    assert_eq!(ws.share_state().all_shares.len(), 4);
    assert!(
        ws.share_state()
            .all_shares
            .iter()
            .find(|s| s.slug == "new-live-2")
            .expect("revoked record remains in all_shares")
            .is_revoked()
    );
}

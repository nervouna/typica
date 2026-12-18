use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use typica_crypto::{
    KdfParams, derive_vault_master_key, encrypt_inline_item, setup_vault_credentials, unwrap_dek,
};
use typica_linux_core::{
    InMemoryKeyring, KEYRING_ACCOUNT_VAULT_PASSPHRASE, LinuxCoreError, LinuxItemCreate,
    LinuxItemPatch, LinuxWorkspaceState, SecretKeyring,
};
use typica_model::{
    AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Item, ItemDetail, ItemKind,
    PushMutation, SyncDeltaEntities, SyncDeltaResponse, SyncEntityType, SyncLogEntry, SyncOp,
    SyncPushResponse,
};

#[derive(Clone)]
struct MockResponse {
    status: u16,
    body: Vec<u8>,
}

impl MockResponse {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            body: serde_json::to_vec(value).unwrap(),
        }
    }
}

struct SetupPauseGate {
    entered_tx: mpsc::UnboundedSender<()>,
    release: Arc<Notify>,
}

struct MockVaultState {
    expected_token: String,
    seq: u64,
    sync_log: Vec<SyncLogEntry>,
    items: HashMap<String, ItemDetail>,
    revisions: HashMap<String, Vec<Value>>,
    vault_params: Option<Value>,
    last_vault_setup_body: Option<Value>,
    vault_setup_calls: usize,
    applied_mutations: HashMap<String, Value>,
    queued_push_failures: VecDeque<MockResponse>,
    setup_pause_gate: Option<SetupPauseGate>,
    requests: Vec<(String, String)>,
}

impl MockVaultState {
    fn new(expected_token: &str) -> Self {
        Self {
            expected_token: expected_token.to_owned(),
            seq: 0,
            sync_log: Vec::new(),
            items: HashMap::new(),
            revisions: HashMap::new(),
            vault_params: None,
            last_vault_setup_body: None,
            vault_setup_calls: 0,
            applied_mutations: HashMap::new(),
            queued_push_failures: VecDeque::new(),
            setup_pause_gate: None,
            requests: Vec::new(),
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

struct MockVaultServer {
    base_url: String,
    state: Arc<Mutex<MockVaultState>>,
    runtime: tokio::runtime::Runtime,
    task: tokio::task::JoinHandle<()>,
}

impl MockVaultServer {
    fn start(expected_token: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        let state = Arc::new(Mutex::new(MockVaultState::new(expected_token)));
        let (tx, rx) = std::sync::mpsc::channel();
        let state_srv = Arc::clone(&state);
        let task = runtime.spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send addr");
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&state_srv);
                tokio::spawn(async move {
                    handle_conn(stream, state).await;
                });
            }
        });
        let base_url = rx.recv().expect("recv addr");
        Self {
            base_url,
            state,
            runtime,
            task,
        }
    }

    fn shutdown(self) {
        self.task.abort();
        self.runtime.shutdown_background();
    }
}

struct ParsedReq {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn read_http_req(stream: &mut TcpStream) -> Option<ParsedReq> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let raw_target = parts.next()?;
    let (path, query) = raw_target
        .split_once('?')
        .map_or((raw_target.to_owned(), String::new()), |(p, q)| {
            (p.to_owned(), q.to_owned())
        });
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some(ParsedReq {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

async fn write_http_resp(stream: &mut TcpStream, resp: &MockResponse) {
    let reason = match resp.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        reason,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&resp.body).await;
    let _ = stream.flush().await;
}

async fn handle_conn(mut stream: TcpStream, state: Arc<Mutex<MockVaultState>>) {
    let Some(req) = read_http_req(&mut stream).await else {
        return;
    };
    let gate_release = if req.method == "PUT" && req.path == "/v1/auth/vault/setup" {
        let mut guard = state.lock().expect("mock state lock");
        if let Some(gate) = guard.setup_pause_gate.take() {
            let _ = gate.entered_tx.send(());
            Some(gate.release)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(release) = gate_release {
        release.notified().await;
    }

    let resp = {
        let mut guard = state.lock().expect("mock state lock");
        guard.requests.push((req.method.clone(), req.path.clone()));
        let expected_auth = format!("Bearer {}", guard.expected_token);
        let auth_hdr = req
            .headers
            .get("authorization")
            .map(String::as_str)
            .unwrap_or("");
        if auth_hdr != expected_auth {
            MockResponse::json(401, &json!({ "error": "Unauthorized" }))
        } else {
            route_request(&mut guard, &req)
        }
    };
    write_http_resp(&mut stream, &resp).await;
}

fn route_request(state: &mut MockVaultState, req: &ParsedReq) -> MockResponse {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/auth/vault/params") => match &state.vault_params {
            Some(params) => MockResponse::json(200, params),
            None => MockResponse::json(
                200,
                &json!({
                    "configured": false,
                    "vault_kdf_salt": null,
                    "vault_key_check": null,
                    "updated_at": null
                }),
            ),
        },
        ("PUT", "/v1/auth/vault/setup") => {
            state.vault_setup_calls += 1;
            let parsed: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            state.last_vault_setup_body = Some(parsed.clone());
            let overwrite = parsed["overwrite"].as_bool() == Some(true);
            if state.vault_params.is_some() && !overwrite {
                return MockResponse::json(409, &json!({ "error": "Vault is already configured" }));
            }
            let mut rekeyed_count = 0usize;
            if let Some(rekeyed) = parsed["rekeyed_revisions"].as_array() {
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
                    if let Some(revs) = state.revisions.get_mut(item_id) {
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
            state.vault_params = Some(stored.clone());
            let mut resp = stored;
            resp["rekeyed_revisions"] = json!(rekeyed_count);
            MockResponse::json(200, &resp)
        }
        ("GET", "/v1/sync/delta") => handle_delta(state, &req.query),
        ("POST", "/v1/sync/push") => handle_push(state, &req.body),
        ("GET", path) if path.starts_with("/v1/items/") && path.ends_with("/revisions") => {
            let item_id = path
                .trim_start_matches("/v1/items/")
                .trim_end_matches("/revisions");
            if state.revisions.contains_key(item_id) || state.items.contains_key(item_id) {
                let revs = state.revisions.get(item_id).cloned().unwrap_or_default();
                MockResponse::json(200, &json!({ "item_id": item_id, "revisions": revs }))
            } else {
                MockResponse::json(404, &json!({ "error": "Item not found" }))
            }
        }
        _ => MockResponse::json(404, &json!({ "error": "Not found" })),
    }
}

fn handle_delta(state: &MockVaultState, query: &str) -> MockResponse {
    let params = parse_query_params(query);
    let since_seq = params
        .get("since_seq")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200);
    let mut matching: Vec<SyncLogEntry> = state
        .sync_log
        .iter()
        .filter(|e| e.seq > since_seq)
        .cloned()
        .collect();
    matching.sort_by_key(|e| e.seq);
    let has_more = matching.len() > limit;
    let page: Vec<SyncLogEntry> = matching.into_iter().take(limit).collect();
    let latest_seq = page.last().map_or(state.seq, |e| e.seq);
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for entry in &page {
        if entry.entity_type == SyncEntityType::Item
            && seen.insert(entry.entity_id.clone())
            && let Some(item) = state.items.get(&entry.entity_id)
        {
            items.push(item.clone());
        }
    }
    let resp = SyncDeltaResponse {
        since_seq,
        latest_seq,
        has_more,
        entries: page,
        entities: SyncDeltaEntities {
            items,
            folders: Vec::new(),
            tags: Vec::new(),
            config: Vec::new(),
        },
    };
    MockResponse::json(200, &serde_json::to_value(resp).unwrap())
}

fn handle_push(state: &mut MockVaultState, body: &[u8]) -> MockResponse {
    if let Some(fail) = state.queued_push_failures.pop_front() {
        return fail;
    }
    let parsed: Value = serde_json::from_slice(body).unwrap_or_default();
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
        if m.entity_type != SyncEntityType::Item {
            let seq = state.next_seq();
            let res = json!({
                "client_mutation_id": m.client_mutation_id,
                "status": "applied",
                "replayed": false,
                "entity_type": m.entity_type,
                "entity_id": entity_id,
                "op": m.op,
                "seq": seq
            });
            state
                .applied_mutations
                .insert(m.client_mutation_id, res.clone());
            results.push(res);
            continue;
        }
        if let Some(existing) = state.items.get(&entity_id).cloned() {
            let base_rev = m.base_revision.unwrap_or(0);
            if base_rev != existing.item.revision {
                let conflict_id = format!("{entity_id}-conflict-{}", state.seq + 1);
                let mut conflict_item = existing.clone();
                conflict_item.item.id = conflict_id.clone();
                conflict_item.item.revision = 1;
                let seq = state.next_seq();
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
                    .insert(m.client_mutation_id, res.clone());
                conflicts.push(res.clone());
                results.push(res);
                continue;
            }
            let mut updated = existing;
            if let Some(title) = data.get("title").and_then(Value::as_str) {
                updated.item.title = title.to_owned();
            }
            if let Some(content_val) = data.get("content_inline") {
                updated.item.content_inline = content_val.as_str().map(ToOwned::to_owned);
                updated.item.byte_size =
                    updated.item.content_inline.as_deref().map_or(0, str::len) as u64;
            }
            if let Some(meta_val) = data.get("encryption_meta") {
                updated.item.encryption_meta = if meta_val.is_null() {
                    None
                } else {
                    Some(meta_val.clone())
                };
            }
            updated.item.revision += 1;
            updated.item.updated_at = 2_000;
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
                    "encryption_mode": "e2ee_v1",
                    "encryption_meta": updated.item.encryption_meta,
                    "content_inline": updated.item.content_inline,
                }));
            state.sync_log.push(SyncLogEntry {
                seq,
                entity_type: SyncEntityType::Item,
                entity_id: entity_id.clone(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 2_000,
            });
            let res = json!({
                "client_mutation_id": m.client_mutation_id,
                "status": "applied",
                "replayed": false,
                "entity_type": "item",
                "entity_id": entity_id,
                "op": "upsert",
                "seq": seq,
                "revision": updated.item.revision,
                "item": updated
            });
            state
                .applied_mutations
                .insert(m.client_mutation_id, res.clone());
            results.push(res);
        } else {
            let enc_mode = data
                .get("encryption_mode")
                .and_then(|v| serde_json::from_value::<EncryptionMode>(v.clone()).ok())
                .unwrap_or(EncryptionMode::None);
            let enc_meta = data
                .get("encryption_meta")
                .cloned()
                .filter(|v| !v.is_null());
            let content_inline = data
                .get("content_inline")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let byte_size = content_inline.as_deref().map_or(0, str::len) as u64;
            let detail = ItemDetail {
                item: Item {
                    id: entity_id.clone(),
                    folder_id: data
                        .get("folder_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    kind: ItemKind::Markdown,
                    mime_type: "text/markdown".to_owned(),
                    title: data
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    content_inline: content_inline.clone(),
                    blob_sha256: None,
                    blob_url: None,
                    byte_size,
                    metadata: json!({}),
                    extracted_text: None,
                    encryption_mode: enc_mode,
                    encryption_meta: enc_meta.clone(),
                    ai_index_status: AiIndexStatus::Disabled,
                    revision: 1,
                    pinned: false,
                    created_at: 1_000,
                    updated_at: 1_000,
                    deleted_at: None,
                },
                tags: Vec::new(),
                backlinks: Vec::new(),
                outgoing_links: Vec::new(),
            };
            let seq = state.next_seq();
            state.items.insert(entity_id.clone(), detail.clone());
            state
                .revisions
                .entry(entity_id.clone())
                .or_default()
                .push(json!({
                    "id": format!("rev-{entity_id}-1"),
                    "item_id": entity_id,
                    "revision": 1,
                    "encryption_mode": if enc_mode == EncryptionMode::E2eeV1 { "e2ee_v1" } else { "none" },
                    "encryption_meta": enc_meta,
                    "content_inline": content_inline,
                }));
            state.sync_log.push(SyncLogEntry {
                seq,
                entity_type: SyncEntityType::Item,
                entity_id: entity_id.clone(),
                op: SyncOp::Upsert,
                payload: None,
                created_at: 1_000,
            });
            let res = json!({
                "client_mutation_id": m.client_mutation_id,
                "status": "applied",
                "replayed": false,
                "entity_type": "item",
                "entity_id": entity_id,
                "op": "upsert",
                "seq": seq,
                "revision": 1,
                "item": detail
            });
            state
                .applied_mutations
                .insert(m.client_mutation_id, res.clone());
            results.push(res);
        }
    }

    let resp = SyncPushResponse {
        results,
        conflicts,
        latest_seq: state.seq,
    };
    MockResponse::json(200, &serde_json::to_value(resp).unwrap())
}

fn make_workspace() -> (TempDir, LinuxWorkspaceState, Arc<InMemoryKeyring>) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("typica.db");
    let blobs_dir = dir.path().join("blobs");
    let keyring = Arc::new(InMemoryKeyring::new());
    let kr: Arc<dyn SecretKeyring> = keyring.clone();
    let ws = LinuxWorkspaceState::open(db_path, blobs_dir, 64 * 1024 * 1024, kr)
        .expect("open workspace");
    (dir, ws, keyring)
}

fn seed_remote_e2ee_item(
    server: &MockVaultServer,
    item_id: &str,
    vmk: &typica_crypto::VaultMasterKey,
    title: &str,
    body: &str,
) {
    let enc = encrypt_inline_item(vmk, "vk_1", item_id, title, Some(body)).expect("encrypt");
    let meta_val = serde_json::to_value(&enc.encryption_meta).expect("meta json");
    let mut s = server.state.lock().expect("lock");
    let detail = ItemDetail {
        item: Item {
            id: item_id.to_owned(),
            folder_id: None,
            kind: ItemKind::Markdown,
            mime_type: "text/markdown".to_owned(),
            title: ENCRYPTED_TITLE_PLACEHOLDER.to_owned(),
            content_inline: enc.content_inline.clone(),
            blob_sha256: None,
            blob_url: None,
            byte_size: 20,
            metadata: json!({}),
            extracted_text: None,
            encryption_mode: EncryptionMode::E2eeV1,
            encryption_meta: Some(meta_val.clone()),
            ai_index_status: AiIndexStatus::Disabled,
            revision: 1,
            pinned: false,
            created_at: 500,
            updated_at: 500,
            deleted_at: None,
        },
        tags: Vec::new(),
        backlinks: Vec::new(),
        outgoing_links: Vec::new(),
    };
    let seq = s.next_seq();
    s.items.insert(item_id.to_owned(), detail);
    s.sync_log.push(SyncLogEntry {
        seq,
        entity_type: SyncEntityType::Item,
        entity_id: item_id.to_owned(),
        op: SyncOp::Upsert,
        payload: None,
        created_at: 500,
    });
    s.revisions.insert(
        item_id.to_owned(),
        vec![json!({
            "id": format!("rev-{item_id}-1"),
            "item_id": item_id,
            "revision": 1,
            "encryption_mode": "e2ee_v1",
            "encryption_meta": meta_val,
            "content_inline": enc.content_inline,
        })],
    );
}

#[test]
fn recover_vault_with_remote_sync_performs_pre_sync_rekeys_remote_revisions_and_pushes() {
    let server = MockVaultServer::start("vault-sync-token");
    let (_dir, mut ws, keyring) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("initial-pass-111")
        .expect("setup vault");
    ws.store_vault_passphrase_in_keyring("initial-pass-111")
        .expect("cache old pass in keyring");

    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 100
        }));
    }

    let old_vmk = derive_vault_master_key("initial-pass-111", &setup.vault_kdf_salt).unwrap();
    seed_remote_e2ee_item(
        &server,
        "remote-vault-1",
        &old_vmk,
        "Remote Secret Title",
        "Remote secret body token_alpha",
    );

    let local_item = ws
        .create_item(LinuxItemCreate {
            title: "Local Secret Title".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Local secret body token_beta".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create local vault item");

    ws.configure_pat(&server.base_url, "vault-sync-token")
        .expect("configure pat");
    ws.lock_vault().expect("lock vault before recovery");

    let old_mnemonic = setup.recovery_words.join(" ");
    let outcome = ws
        .recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect("recover vault with remote sync");

    assert!(outcome.synced_remote);
    assert!(!outcome.incomplete_remote_rotation);
    assert_eq!(outcome.pending_outbox, 0);
    assert!(outcome.push_error.is_none());
    assert_eq!(outcome.rekeyed_items, 2);
    assert!(outcome.rekeyed_revisions_count >= 2);
    assert_eq!(outcome.pushed_acked, 2);
    assert_eq!(outcome.recovery_words.len(), 24);
    assert!(!outcome.recovery_base32_grouped.is_empty());
    assert!(ws.is_vault_unlocked());
    assert_eq!(ws.outbox_pending(), 0);
    assert!(
        keyring
            .load_secret(KEYRING_ACCOUNT_VAULT_PASSPHRASE)
            .unwrap()
            .is_none()
    );

    {
        let s = server.state.lock().expect("lock");
        let setup_body = s
            .last_vault_setup_body
            .as_ref()
            .expect("PUT /v1/auth/vault/setup body");
        assert_eq!(setup_body["overwrite"], true);
        assert_eq!(setup_body["vault_kdf_salt"], outcome.vault_kdf_salt);
        assert_eq!(setup_body["vault_key_check"], outcome.vault_key_check);
        let rekeyed_revs = setup_body["rekeyed_revisions"]
            .as_array()
            .expect("rekeyed_revisions array");
        assert!(rekeyed_revs.len() >= 2);

        let new_vmk = derive_vault_master_key("rotated-pass-222", &outcome.vault_kdf_salt).unwrap();
        let remote_meta: typica_crypto::EncryptionMeta = serde_json::from_value(
            s.items["remote-vault-1"]
                .item
                .encryption_meta
                .clone()
                .unwrap(),
        )
        .unwrap();
        assert!(unwrap_dek(&new_vmk, &remote_meta.wrapped_dek, "remote-vault-1").is_ok());

        let remote_rev_meta: typica_crypto::EncryptionMeta =
            serde_json::from_value(s.revisions["remote-vault-1"][0]["encryption_meta"].clone())
                .unwrap();
        assert!(unwrap_dek(&new_vmk, &remote_rev_meta.wrapped_dek, "remote-vault-1").is_ok());
    }

    let remote_view = ws
        .get_item("remote-vault-1")
        .expect("get remote")
        .expect("remote exists");
    assert_eq!(remote_view.item.title, "Remote Secret Title");
    assert_eq!(
        remote_view.item.content_inline.as_deref(),
        Some("Remote secret body token_alpha")
    );
    let local_view = ws
        .get_item(&local_item.item.id)
        .expect("get local")
        .expect("local exists");
    assert_eq!(local_view.item.title, "Local Secret Title");
    let hits_alpha = ws
        .search("token_alpha", None, None, 10, 0)
        .expect("search alpha");
    assert!(hits_alpha.iter().any(|h| h.item_id == "remote-vault-1"));
    let hits_beta = ws
        .search("token_beta", None, None, 10, 0)
        .expect("search beta");
    assert!(hits_beta.iter().any(|h| h.item_id == local_item.item.id));

    ws.lock_vault().expect("lock after rotation");
    assert!(!ws.unlock_vault("initial-pass-111").expect("old fails"));
    assert!(ws.unlock_vault("rotated-pass-222").expect("new works"));
    ws.lock_vault().expect("lock again");
    assert!(
        !ws.unlock_vault_with_recovery_key(&old_mnemonic)
            .expect("old recovery fails")
    );
    let new_mnemonic = outcome.recovery_words.join(" ");
    assert!(
        ws.unlock_vault_with_recovery_key(&new_mnemonic)
            .expect("new mnemonic recovery works")
    );
    ws.lock_vault().expect("lock again");
    assert!(
        ws.unlock_vault_with_recovery_key(&outcome.recovery_base32_grouped)
            .expect("new base32 recovery works")
    );

    server.shutdown();
}

#[test]
fn recover_vault_with_remote_sync_rejects_dirty_sync_and_params_mismatch_without_rotating() {
    let server = MockVaultServer::start("vault-dirty-token");
    let (_dir, mut ws, _) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("initial-pass-111")
        .expect("setup vault");
    let old_mnemonic = setup.recovery_words.join(" ");
    ws.configure_pat(&server.base_url, "vault-dirty-token")
        .expect("configure pat");

    let other_bundle = setup_vault_credentials("other-pass-999", KdfParams::interactive()).unwrap();
    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": other_bundle.vault_kdf_salt,
            "vault_key_check": other_bundle.vault_key_check,
            "updated_at": 100
        }));
    }

    let mismatch_err = ws
        .recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect_err("params mismatch must reject");
    assert!(
        mismatch_err.to_string().contains("do not match")
            || mismatch_err.to_string().contains("mismatch")
    );
    assert_eq!(server.state.lock().unwrap().vault_setup_calls, 0);

    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 100
        }));
        s.queued_push_failures
            .push_back(MockResponse::json(503, &json!({ "error": "server busy" })));
    }

    let _local = ws
        .create_item(LinuxItemCreate {
            title: "Dirty Local Item".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Pending outbox body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create dirty item");

    let dirty_err = ws
        .recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect_err("dirty pre-rotation sync failure must reject");
    assert!(!dirty_err.to_string().is_empty());
    assert_eq!(server.state.lock().unwrap().vault_setup_calls, 0);

    ws.lock_vault().expect("lock vault");
    assert!(
        ws.unlock_vault("initial-pass-111")
            .expect("old pass preserved")
    );
    assert!(
        !ws.unlock_vault("rotated-pass-222")
            .expect("new pass not applied")
    );

    server.shutdown();
}

#[test]
fn recover_vault_with_remote_sync_returns_incomplete_rotation_and_recovers_via_sync() {
    let server = MockVaultServer::start("vault-partial-token");
    let (_dir, mut ws, _) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("initial-pass-111")
        .expect("setup vault");
    let old_mnemonic = setup.recovery_words.join(" ");
    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 100
        }));
    }

    let item = ws
        .create_item(LinuxItemCreate {
            title: "Partial Push Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Secret body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create item");

    ws.configure_pat(&server.base_url, "vault-partial-token")
        .expect("configure pat");
    ws.sync_now().expect("clean initial sync");
    assert_eq!(ws.outbox_pending(), 0);

    {
        let mut s = server.state.lock().expect("lock");
        s.queued_push_failures.push_back(MockResponse::json(
            503,
            &json!({ "error": "temporary outage" }),
        ));
    }

    let outcome = ws
        .recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect("incomplete push returns structured outcome preserving new recovery key");

    assert!(!outcome.synced_remote);
    assert!(outcome.incomplete_remote_rotation);
    assert!(outcome.pending_outbox > 0);
    assert!(
        outcome
            .push_error
            .as_deref()
            .is_some_and(|e| e.contains("incomplete_remote_rotation"))
    );
    assert_eq!(outcome.recovery_words.len(), 24);
    assert!(!outcome.recovery_base32_grouped.is_empty());
    assert!(ws.is_vault_unlocked());
    assert_eq!(ws.outbox_pending(), outcome.pending_outbox);
    assert_eq!(server.state.lock().unwrap().vault_setup_calls, 1);

    std::thread::sleep(Duration::from_millis(600));
    let sync_rep = ws.sync_now().expect("retry sync clears outbox");
    assert_eq!(sync_rep.outbox_pending, 0);
    assert!(sync_rep.pushed_acked >= 1);
    assert_eq!(ws.outbox_pending(), 0);

    let new_vmk = derive_vault_master_key("rotated-pass-222", &outcome.vault_kdf_salt).unwrap();
    {
        let s = server.state.lock().expect("lock");
        let server_meta: typica_crypto::EncryptionMeta =
            serde_json::from_value(s.items[&item.item.id].item.encryption_meta.clone().unwrap())
                .unwrap();
        assert!(unwrap_dek(&new_vmk, &server_meta.wrapped_dek, &item.item.id).is_ok());
    }

    server.shutdown();
}

#[test]
fn recover_vault_with_remote_sync_guards_concurrent_mutations_and_preserves_lock_vault_and_lock_app()
 {
    let server = MockVaultServer::start("vault-lock-token");
    let (_dir, mut ws, _) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("initial-pass-111")
        .expect("setup vault");
    ws.set_local_pin("4321").expect("set local pin");
    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 100
        }));
    }

    let item = ws
        .create_item(LinuxItemCreate {
            title: "Guarded Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Guarded body token_guard".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create item");
    ws.select_item(Some(&item.item.id)).expect("select item");
    ws.configure_pat(&server.base_url, "vault-lock-token")
        .expect("configure pat");
    ws.sync_now().expect("initial sync");

    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    {
        let mut s = server.state.lock().expect("lock");
        s.setup_pause_gate = Some(SetupPauseGate {
            entered_tx,
            release: Arc::clone(&release),
        });
    }

    let old_mnemonic = setup.recovery_words.join(" ");
    let runner = ws
        .begin_recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect("begin rotation");
    assert!(ws.is_vault_rotation_in_progress());

    let handle = ws.tokio_handle().spawn(async move { runner.run().await });
    ws.tokio_handle()
        .block_on(async { entered_rx.recv().await })
        .expect("server reached PUT /v1/auth/vault/setup");

    let create_err = ws
        .create_item(LinuxItemCreate {
            title: "Blocked".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Blocked".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: false,
        })
        .expect_err("create_item rejected during rotation");
    assert!(matches!(create_err, LinuxCoreError::Conflict(_)));

    let patch_err = ws
        .patch_item(
            &item.item.id,
            LinuxItemPatch {
                base_revision: item.item.revision,
                title: Some("Mutated".to_string()),
                ..Default::default()
            },
            "owner",
        )
        .expect_err("patch_item rejected during rotation");
    assert!(matches!(patch_err, LinuxCoreError::Conflict(_)));

    assert!(matches!(
        ws.begin_sync_now(),
        Err(LinuxCoreError::Conflict(_))
    ));
    assert!(matches!(
        ws.unlock_vault("initial-pass-111"),
        Err(LinuxCoreError::Conflict(_))
    ));

    ws.lock_vault()
        .expect("lock_vault succeeds during rotation");
    assert!(!ws.is_vault_unlocked());

    release.notify_waiters();
    let exec = ws
        .tokio_handle()
        .block_on(handle)
        .expect("join rotation task");
    let outcome1 = ws
        .finish_recover_vault_with_remote_sync(exec)
        .expect("finish rotation");
    assert!(outcome1.synced_remote);
    assert!(!ws.is_vault_rotation_in_progress());

    assert!(!ws.is_vault_unlocked());
    let locked_snap = ws
        .get_item_snapshot(&item.item.id)
        .expect("snap")
        .expect("exists");
    assert!(locked_snap.decryption_locked);
    assert_eq!(locked_snap.item.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert!(ws.layout().draft.locked);
    assert!(
        ws.search("token_guard", None, None, 10, 0)
            .expect("search while locked")
            .is_empty()
    );

    assert!(ws.unlock_vault("rotated-pass-222").expect("unlock new"));
    assert!(ws.is_vault_unlocked());

    let (entered_tx2, mut entered_rx2) = mpsc::unbounded_channel();
    let release2 = Arc::new(Notify::new());
    {
        let mut s = server.state.lock().expect("lock");
        s.setup_pause_gate = Some(SetupPauseGate {
            entered_tx: entered_tx2,
            release: Arc::clone(&release2),
        });
    }
    let second_mnemonic = outcome1.recovery_words.join(" ");
    let runner2 = ws
        .begin_recover_vault_with_remote_sync(&second_mnemonic, "rotated-pass-333")
        .expect("begin second rotation");
    let handle2 = ws.tokio_handle().spawn(async move { runner2.run().await });
    ws.tokio_handle()
        .block_on(async { entered_rx2.recv().await })
        .expect("server reached second setup");

    ws.lock_app().expect("lock_app succeeds during rotation");
    assert!(ws.is_app_locked());

    release2.notify_waiters();
    let exec2 = ws
        .tokio_handle()
        .block_on(handle2)
        .expect("join second task");
    let outcome2 = ws
        .finish_recover_vault_with_remote_sync(exec2)
        .expect("finish second rotation");
    assert!(outcome2.synced_remote);
    assert!(!ws.is_vault_rotation_in_progress());
    assert!(ws.is_app_locked());
    assert!(!ws.is_vault_unlocked());

    assert!(ws.unlock_app_with_pin("4321").expect("unlock pin"));
    assert!(!ws.is_app_locked());
    assert!(!ws.is_vault_unlocked());
    assert!(
        ws.unlock_vault_with_recovery_key(&outcome2.recovery_base32_grouped)
            .expect("unlock with rotated recovery key")
    );
    let final_view = ws
        .get_item(&item.item.id)
        .expect("get final")
        .expect("exists");
    assert_eq!(final_view.item.title, "Guarded Secret");

    server.shutdown();
}

#[test]
fn recover_vault_with_remote_sync_falls_back_to_local_when_offline_and_unlocks_by_recovery_key() {
    let (_dir, mut ws, _) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("offline-pass-111")
        .expect("setup vault");
    let item = ws
        .create_item(LinuxItemCreate {
            title: "Offline Vault Note".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Offline body".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create item");

    ws.lock_vault().expect("lock vault");
    assert!(
        !ws.unlock_vault_with_recovery_key("AB12-CD34-EF56")
            .unwrap_or(false)
    );
    assert!(
        ws.unlock_vault_with_recovery_key(&setup.recovery_base32_grouped)
            .expect("unlock with base32 recovery key")
    );
    ws.lock_vault().expect("lock again");

    let mnemonic = setup.recovery_words.join(" ");
    let outcome = ws
        .recover_vault_with_remote_sync(&mnemonic, "offline-pass-222")
        .expect("offline local fallback");
    assert!(!outcome.synced_remote);
    assert!(!outcome.incomplete_remote_rotation);
    assert_eq!(outcome.rekeyed_items, 1);
    assert_eq!(outcome.pushed_acked, 0);
    assert_eq!(outcome.recovery_words.len(), 24);
    assert!(ws.is_vault_unlocked());

    let loaded = ws
        .get_item(&item.item.id)
        .expect("get item")
        .expect("exists");
    assert_eq!(loaded.item.title, "Offline Vault Note");

    ws.lock_vault().expect("lock after offline rotate");
    assert!(
        ws.unlock_vault_with_recovery_key(&outcome.recovery_words.join(" "))
            .expect("unlock with rotated mnemonic")
    );
}

#[test]
fn recover_vault_locking_app_redacts_clean_draft_and_items_and_preserves_pending_outcome() {
    let server = MockVaultServer::start("vault-clean-lock-token");
    let (dir, mut ws, keyring) = make_workspace();

    let setup = ws
        .setup_vault_with_recovery("initial-pass-111")
        .expect("setup vault");
    ws.set_local_pin("4321").expect("set local pin");
    {
        let mut s = server.state.lock().expect("lock");
        s.vault_params = Some(json!({
            "configured": true,
            "vault_kdf_salt": setup.vault_kdf_salt,
            "vault_key_check": setup.vault_key_check,
            "updated_at": 100
        }));
    }

    let item = ws
        .create_item(LinuxItemCreate {
            title: "Clean Vault Secret".to_string(),
            kind: ItemKind::Markdown,
            content_inline: Some("Clean secret body token_p1".to_string()),
            folder_id: None,
            pinned: false,
            tag_names: vec![],
            encrypt: true,
        })
        .expect("create item");
    ws.select_item(Some(&item.item.id)).expect("select item");
    assert!(!ws.layout().draft.is_dirty());
    assert_eq!(ws.layout().draft.title_draft, "Clean Vault Secret");
    assert_eq!(
        ws.layout().draft.content_draft,
        "Clean secret body token_p1"
    );
    assert!(
        ws.items().iter().any(|v| v.id == item.item.id
            && v.title == "Clean Vault Secret"
            && !v.decryption_locked)
    );

    ws.configure_pat(&server.base_url, "vault-clean-lock-token")
        .expect("configure pat");
    ws.sync_now().expect("initial sync");

    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    {
        let mut s = server.state.lock().expect("lock");
        s.setup_pause_gate = Some(SetupPauseGate {
            entered_tx,
            release: Arc::clone(&release),
        });
        s.queued_push_failures.push_back(MockResponse::json(
            503,
            &json!({ "error": "temporary outage" }),
        ));
    }

    let old_mnemonic = setup.recovery_words.join(" ");
    let runner = ws
        .begin_recover_vault_with_remote_sync(&old_mnemonic, "rotated-pass-222")
        .expect("begin rotation");
    let handle = ws.tokio_handle().spawn(async move { runner.run().await });
    ws.tokio_handle()
        .block_on(async { entered_rx.recv().await })
        .expect("server reached PUT /v1/auth/vault/setup");

    ws.lock_app().expect("lock_app during rotation");
    assert!(ws.is_app_locked());

    release.notify_waiters();
    let exec = ws
        .tokio_handle()
        .block_on(handle)
        .expect("join rotation task");
    let outcome = ws
        .finish_recover_vault_with_remote_sync(exec)
        .expect("finish rotation while locked");
    assert!(outcome.incomplete_remote_rotation);
    assert!(outcome.pending_outbox > 0);
    assert!(ws.is_app_locked());
    assert!(!ws.is_vault_unlocked());

    assert!(!ws.has_pending_vault_rotation_outcome());
    assert!(ws.pending_vault_rotation_outcome().is_none());
    assert!(ws.take_pending_vault_rotation_outcome().is_none());

    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());
    assert!(ws.layout().draft.clean_title.is_empty());
    assert!(ws.layout().draft.clean_content.is_empty());
    assert!(ws.items().iter().all(|v| {
        v.decryption_locked && v.title == ENCRYPTED_TITLE_PLACEHOLDER && v.content_inline.is_none()
    }));

    assert!(ws.unlock_app_with_pin("4321").expect("unlock app"));
    assert!(!ws.is_app_locked());
    assert!(!ws.is_vault_unlocked());
    assert!(ws.layout().draft.locked);
    assert!(ws.layout().draft.title_draft.is_empty());
    assert!(ws.layout().draft.content_draft.is_empty());
    assert!(ws.layout().draft.clean_title.is_empty());
    assert!(ws.layout().draft.clean_content.is_empty());
    assert!(ws.items().iter().all(|v| {
        v.decryption_locked && v.title == ENCRYPTED_TITLE_PLACEHOLDER && v.content_inline.is_none()
    }));
    assert!(
        ws.search("token_p1", None, None, 10, 0)
            .expect("search while vault locked")
            .is_empty()
    );

    assert!(ws.has_pending_vault_rotation_outcome());
    assert_eq!(ws.pending_vault_rotation_outcome(), Some(&outcome));

    ws.lock_app()
        .expect("re-lock before taking pending outcome");
    assert!(!ws.has_pending_vault_rotation_outcome());
    assert!(ws.pending_vault_rotation_outcome().is_none());
    assert!(ws.take_pending_vault_rotation_outcome().is_none());

    assert!(ws.unlock_app_with_pin("4321").expect("unlock app again"));
    assert!(ws.has_pending_vault_rotation_outcome());
    let taken = ws
        .take_pending_vault_rotation_outcome()
        .expect("pending rotation outcome surfaced after unlock");
    assert_eq!(taken, outcome);
    assert!(!ws.has_pending_vault_rotation_outcome());
    assert!(ws.take_pending_vault_rotation_outcome().is_none());

    drop(ws);
    let kr: Arc<dyn SecretKeyring> = keyring;
    let mut reopened = LinuxWorkspaceState::open(
        dir.path().join("typica.db"),
        dir.path().join("blobs"),
        64 * 1024 * 1024,
        kr,
    )
    .expect("reopen workspace");
    assert!(!reopened.has_pending_vault_rotation_outcome());
    assert!(reopened.pending_vault_rotation_outcome().is_none());
    assert!(
        reopened
            .unlock_app_with_pin("4321")
            .expect("unlock reopened app")
    );
    assert!(!reopened.has_pending_vault_rotation_outcome());
    assert!(
        reopened
            .unlock_vault_with_recovery_key(&taken.recovery_base32_grouped)
            .expect("unlock vault with preserved recovery key")
    );
    let restored = reopened
        .get_item(&item.item.id)
        .expect("get restored")
        .expect("exists");
    assert_eq!(restored.item.title, "Clean Vault Secret");
    assert_eq!(
        restored.item.content_inline.as_deref(),
        Some("Clean secret body token_p1")
    );

    server.shutdown();
}

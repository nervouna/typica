use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use typica_crypto::{
    KdfParams, encrypt_inline_item, encrypt_item_blob, setup_vault_credentials, unwrap_dek,
};
use typica_model::{
    AiIndexStatus, BlobMeta, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, FolderCreate, ItemCreate,
    ItemKind, SyncOp,
};
use typica_storage::{BlobCache, LocalSearchQuery, Storage};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_typica")
}

struct TestEnv {
    dir: TempDir,
}

impl TestEnv {
    fn new() -> Self {
        Self {
            dir: TempDir::new().expect("tempdir"),
        }
    }

    fn config_dir(&self) -> String {
        self.dir.path().join("config").to_string_lossy().to_string()
    }

    fn db_path(&self) -> String {
        self.dir
            .path()
            .join("typica.db")
            .to_string_lossy()
            .to_string()
    }

    fn blobs_dir(&self) -> String {
        self.dir.path().join("blobs").to_string_lossy().to_string()
    }

    fn run_cli(&self, args: &[&str]) -> (bool, Value, String) {
        let mut cmd = Command::new(bin_path());
        cmd.arg("--config-dir")
            .arg(self.config_dir())
            .arg("--db")
            .arg(self.db_path())
            .arg("--blobs-dir")
            .arg(self.blobs_dir())
            .arg("--json");
        for arg in args {
            cmd.arg(arg);
        }
        let out = cmd.output().expect("run cli");
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let parsed = serde_json::from_str(&stdout).unwrap_or(Value::Null);
        (out.status.success(), parsed, stderr)
    }

    fn run_cli_raw(&self, args: &[&str]) -> (bool, String, String) {
        let mut cmd = Command::new(bin_path());
        cmd.arg("--config-dir")
            .arg(self.config_dir())
            .arg("--db")
            .arg(self.db_path())
            .arg("--blobs-dir")
            .arg(self.blobs_dir());
        for arg in args {
            cmd.arg(arg);
        }
        let out = cmd.output().expect("run cli raw");
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        (out.status.success(), stdout, stderr)
    }
}

struct McpSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl McpSession {
    fn spawn(env: &TestEnv, extra_args: &[&str], env_vars: &[(&str, &str)]) -> Self {
        let mut cmd = Command::new(bin_path());
        cmd.arg("--config-dir")
            .arg(env.config_dir())
            .arg("--db")
            .arg(env.db_path())
            .arg("--blobs-dir")
            .arg(env.blobs_dir())
            .arg("mcp")
            .arg("--stdio");
        for arg in extra_args {
            cmd.arg(arg);
        }
        for (k, v) in env_vars {
            cmd.env(k, v);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn send_notification(&mut self, method: &str, params: Option<Value>) {
        let msg = match params {
            Some(p) => json!({ "jsonrpc": "2.0", "method": method, "params": p }),
            None => json!({ "jsonrpc": "2.0", "method": method }),
        };
        let line = serde_json::to_string(&msg).expect("serialize");
        writeln!(self.stdin, "{line}").expect("write stdin");
        self.stdin.flush().expect("flush stdin");
    }

    fn request(&mut self, id: u64, method: &str, params: Option<Value>) -> Value {
        let msg = match params {
            Some(p) => json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": p }),
            None => json!({ "jsonrpc": "2.0", "id": id, "method": method }),
        };
        let line = serde_json::to_string(&msg).expect("serialize");
        writeln!(self.stdin, "{line}").expect("write stdin");
        self.stdin.flush().expect("flush stdin");
        let mut resp_line = String::new();
        let n = self.stdout.read_line(&mut resp_line).expect("read stdout");
        assert!(n > 0, "unexpected EOF waiting for JSON-RPC id={id}");
        serde_json::from_str(&resp_line).expect("parse response json")
    }

    fn call_tool(&mut self, id: u64, name: &str, arguments: Value) -> (bool, Value) {
        let resp = self.request(
            id,
            "tools/call",
            Some(json!({ "name": name, "arguments": arguments })),
        );
        if resp.get("error").is_some() {
            return (true, resp);
        }
        let result = resp.get("result").expect("tool result");
        let is_err = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool content text");
        let parsed = serde_json::from_str(text).unwrap_or_else(|_| json!({ "message": text }));
        (is_err, parsed)
    }

    fn close(mut self) {
        drop(self.stdin);
        let status = self.child.wait().expect("wait mcp");
        assert!(status.success(), "mcp process failed: {status:?}");
    }
}

#[derive(Clone, Default)]
struct MockServerState {
    requests: Vec<(String, String, String)>,
    items: HashMap<String, Value>,
    revisions: HashMap<String, Vec<Value>>,
    blobs: HashMap<String, Vec<u8>>,
    shares: HashMap<String, Value>,
    tokens: Vec<Value>,
    vault_params: Option<Value>,
    last_seq: i64,
    push_override_statuses: VecDeque<u16>,
    multipart_threshold_bytes: Option<u64>,
    multipart_part_size_bytes: Option<u64>,
    multipart_parts: HashMap<String, Vec<(u32, Vec<u8>)>>,
    remote_graph: Option<Value>,
    dynamic_search: bool,
    ai_statuses: HashMap<String, Value>,
    configs: HashMap<String, Value>,
    folder_scoped_token: Option<String>,
    passkeys: Vec<Value>,
    non_session_tokens: HashSet<String>,
    non_owner_tokens: HashSet<String>,
    owner_password: Option<String>,
    enforce_item_revision_conflict: bool,
}

fn spawn_mock_server() -> (String, Arc<Mutex<MockServerState>>, thread::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(MockServerState::default()));
    let state_clone = state.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            tx.send(format!("http://{addr}")).expect("send addr");
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let st = state_clone.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let mut lines = head.lines();
                    let req_line = lines.next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_string();
                    let path = parts.next().unwrap_or("/").to_string();
                    let mut content_len: usize = 0;
                    let mut auth_header: Option<String> = None;
                    for l in lines {
                        if let Some((k, v)) = l.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("authorization") {
                                auth_header = Some(v.trim().to_string());
                            }
                        }
                    }
                    while buf.len() < header_end + content_len {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body_bytes = &buf[header_end..buf.len().min(header_end + content_len)];
                    let body_str = String::from_utf8_lossy(body_bytes).to_string();

                    let route = path.split('?').next().unwrap_or(&path);
                    if method == "PUT" && route.starts_with("/v1/blobs/upload/") {
                        let sha = route.trim_start_matches("/v1/blobs/upload/").to_string();
                        st.lock()
                            .expect("lock")
                            .blobs
                            .insert(sha, body_bytes.to_vec());
                    }
                    if method == "PUT"
                        && route.starts_with("/v1/blobs/multipart/")
                        && route.contains("/part/")
                    {
                        let rest = route.trim_start_matches("/v1/blobs/multipart/");
                        let (upload_id, part_raw) = rest.rsplit_once("/part/").unwrap_or(("", "0"));
                        let part_number = part_raw.parse::<u32>().unwrap_or(0);
                        {
                            let mut guard = st.lock().expect("lock");
                            guard.requests.push((
                                method.to_string(),
                                path.to_string(),
                                format!("len={}", body_bytes.len()),
                            ));
                            guard
                                .multipart_parts
                                .entry(upload_id.to_string())
                                .or_default()
                                .push((part_number, body_bytes.to_vec()));
                        }
                        let resp_body = serde_json::to_string(&json!({
                            "part_number": part_number,
                            "etag": format!("mock-etag-{part_number}")
                        }))
                        .expect("part json");
                        let raw = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp_body.len(),
                            resp_body
                        );
                        let _ = stream.write_all(raw.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }
                    if method == "GET" && route.starts_with("/v1/blobs/") {
                        let sha = route.trim_start_matches("/v1/blobs/").to_string();
                        let found_blob = {
                            let mut guard = st.lock().expect("lock");
                            guard
                                .requests
                                .push((method.to_string(), path.to_string(), String::new()));
                            guard.blobs.get(&sha).cloned()
                        };
                        if let Some(raw_blob) = found_blob {
                            let head_raw = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                raw_blob.len()
                            );
                            let _ = stream.write_all(head_raw.as_bytes()).await;
                            let _ = stream.write_all(&raw_blob).await;
                            let _ = stream.shutdown().await;
                            return;
                        }
                    }

                    let (status_code, resp_json, extra_etag) =
                        if let Some(config_resp) = try_handle_config_mock_request(
                            &st,
                            &method,
                            &path,
                            auth_header.as_deref(),
                            &body_str,
                        ) {
                            config_resp
                        } else {
                            let (code, json) = handle_mock_request(
                                &st,
                                &method,
                                &path,
                                auth_header.as_deref(),
                                &body_str,
                            );
                            (code, json, None)
                        };
                    let resp_body = serde_json::to_string(&resp_json).expect("resp json");
                    let status_text = match status_code {
                        200 => "OK",
                        201 => "Created",
                        202 => "Accepted",
                        401 => "Unauthorized",
                        403 => "Forbidden",
                        404 => "Not Found",
                        409 => "Conflict",
                        429 => "Too Many Requests",
                        503 => "Service Unavailable",
                        _ => "Bad Request",
                    };
                    let etag_line = extra_etag
                        .map(|etag| format!("ETag: {etag}\r\n"))
                        .unwrap_or_default();
                    let raw = format!(
                        "HTTP/1.1 {status_code} {status_text}\r\nContent-Type: application/json\r\n{etag_line}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });
    let url = rx.recv().expect("url");
    (url, state, handle)
}

fn try_handle_config_mock_request(
    state: &Arc<Mutex<MockServerState>>,
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: &str,
) -> Option<(u16, Value, Option<String>)> {
    let route = path.split('?').next().unwrap_or(path);
    if !route.starts_with("/v1/config/") {
        return None;
    }
    let mut guard = state.lock().expect("lock");
    guard
        .requests
        .push((method.to_string(), path.to_string(), body.to_string()));
    let is_folder_scoped = guard
        .folder_scoped_token
        .as_ref()
        .is_some_and(|tok| auth_header == Some(&format!("Bearer {tok}")));
    if is_folder_scoped {
        return Some((
            403,
            json!({
                "error": "Forbidden",
                "message": "Folder-scoped tokens cannot access global config"
            }),
            None,
        ));
    }
    let key = route.trim_start_matches("/v1/config/").trim().to_string();
    if key.is_empty() || key.len() > 128 {
        return Some((400, json!({ "error": "Invalid config key" }), None));
    }
    if method == "GET" {
        return Some(match guard.configs.get(&key) {
            Some(entry) => {
                let etag = entry["revision"].as_u64().map(|r| format!("\"{r}\""));
                (200, entry.clone(), etag)
            }
            None => (404, json!({ "error": "Config entry not found" }), None),
        });
    }
    if method == "PUT" {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        let Some(val) = v.get("value").cloned() else {
            return Some((400, json!({ "error": "Config value is required" }), None));
        };
        let base_rev = v.get("base_revision").and_then(Value::as_u64);
        if let Some(existing) = guard.configs.get(&key).cloned() {
            let curr_rev = existing["revision"].as_u64().unwrap_or(1);
            if let Some(expected) = base_rev
                && expected != curr_rev
            {
                return Some((
                    409,
                    json!({
                        "error": "Config revision conflict",
                        "current_revision": curr_rev,
                        "base_revision": expected
                    }),
                    Some(format!("\"{curr_rev}\"")),
                ));
            }
            let next_rev = curr_rev + 1;
            let entry = json!({
                "key": key,
                "value": val,
                "revision": next_rev,
                "updated_at": 1700000000000_i64 + (next_rev as i64)
            });
            guard.configs.insert(key, entry.clone());
            return Some((200, entry, Some(format!("\"{next_rev}\""))));
        } else {
            if base_rev.is_some() {
                return Some((
                    409,
                    json!({ "error": "Config entry not found for base_revision" }),
                    None,
                ));
            }
            let entry = json!({
                "key": key,
                "value": val,
                "revision": 1,
                "updated_at": 1700000000001_i64
            });
            guard.configs.insert(key, entry.clone());
            return Some((200, entry, Some("\"1\"".to_string())));
        }
    }
    None
}

fn percent_decode_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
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

fn handle_mock_request(
    state: &Arc<Mutex<MockServerState>>,
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: &str,
) -> (u16, Value) {
    let mut guard = state.lock().expect("lock");
    guard
        .requests
        .push((method.to_string(), path.to_string(), body.to_string()));
    let bearer_tok = auth_header
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("");
    let is_non_session = guard.non_session_tokens.contains(bearer_tok);
    let is_non_owner = guard.non_owner_tokens.contains(bearer_tok);
    let route = path.split('?').next().unwrap_or(path);
    match (method, route) {
        ("POST", "/v1/auth/login/password") => (
            200,
            json!({
                "owner": { "username": "owner" },
                "token": "pat_mock_token_123",
                "token_id": "tok_login_1",
                "token_type": "pat",
                "scopes": ["read", "write", "admin"],
                "expires_at": null
            }),
        ),
        ("POST", "/v1/auth/logout") => (
            200,
            json!({
                "ok": true,
                "revoked": true,
                "token_id": "tok_login_1",
                "revoked_at": 1700000100000_i64
            }),
        ),
        ("GET", "/v1/auth/passkeys") => {
            if is_non_owner {
                (
                    403,
                    json!({
                        "error": "Forbidden",
                        "message": "Missing required scope: owner"
                    }),
                )
            } else {
                (200, json!({ "passkeys": guard.passkeys }))
            }
        }
        ("DELETE", p) if p.starts_with("/v1/auth/passkeys/") => {
            if is_non_owner || is_non_session {
                (
                    403,
                    json!({
                        "error": "Forbidden",
                        "message": "Passkey revocation requires an owner session"
                    }),
                )
            } else {
                let raw_id = p.trim_start_matches("/v1/auth/passkeys/");
                let id = percent_decode_segment(raw_id);
                let before = guard.passkeys.len();
                guard
                    .passkeys
                    .retain(|pk| pk["credential_id"].as_str() != Some(id.as_str()));
                if guard.passkeys.len() == before {
                    (404, json!({ "error": "Passkey not found" }))
                } else {
                    (
                        200,
                        json!({
                            "ok": true,
                            "credential_id": id,
                            "deleted": true
                        }),
                    )
                }
            }
        }
        ("PUT", "/v1/auth/password") => {
            if is_non_owner || is_non_session {
                (
                    403,
                    json!({
                        "error": "Forbidden",
                        "message": "Password change requires an owner session"
                    }),
                )
            } else {
                let v: Value = serde_json::from_str(body).unwrap_or_default();
                let current = v["current_password"].as_str().unwrap_or("");
                let new_pw = v["new_password"].as_str().unwrap_or("");
                let revoke_other = v["revoke_other_sessions"].as_bool().unwrap_or(true);
                if let Some(expected) = guard.owner_password.as_deref()
                    && current != expected
                {
                    return (401, json!({ "error": "Invalid current password" }));
                }
                if new_pw.chars().count() < 8 {
                    return (400, json!({ "error": "Validation failed" }));
                }
                guard.owner_password = Some(new_pw.to_string());
                let revoked_sessions = if revoke_other { 2 } else { 0 };
                (
                    200,
                    json!({
                        "ok": true,
                        "updated_at": 1700000300000_i64,
                        "revoked_sessions": revoked_sessions
                    }),
                )
            }
        }
        ("GET", "/v1/auth/tokens") => (200, json!({ "tokens": guard.tokens })),
        ("POST", "/v1/auth/tokens") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            if v["token_type"].as_str() == Some("session") && (is_non_owner || is_non_session) {
                return (
                    403,
                    json!({
                        "error": "Forbidden",
                        "message": "Issuing session tokens requires an owner session"
                    }),
                );
            }
            let id = format!("tok_{}", guard.tokens.len() + 1);
            let created = json!({
                "id": id,
                "name": v["name"],
                "token": "mcp_mock_token_xyz",
                "token_type": v["token_type"],
                "scopes": v["scopes"],
                "folder_scope": v["folder_scope"],
                "expires_at": null,
                "created_at": 1700000000000_i64
            });
            guard.tokens.push(created.clone());
            (201, created)
        }
        ("DELETE", p) if p.starts_with("/v1/auth/tokens/") => {
            let id = p.trim_start_matches("/v1/auth/tokens/").to_string();
            guard
                .tokens
                .retain(|t| t["id"].as_str() != Some(id.as_str()));
            (
                200,
                json!({ "ok": true, "id": id, "revoked_at": 1700000200000_i64 }),
            )
        }
        ("PUT", "/v1/auth/vault/setup") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let overwrite = v["overwrite"].as_bool() == Some(true);
            if guard.vault_params.is_some() && !overwrite {
                (409, json!({ "error": "Vault is already configured" }))
            } else {
                if overwrite && let Some(rekeyed) = v["rekeyed_revisions"].as_array() {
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
                                }
                            }
                        }
                    }
                }
                let stored = json!({
                    "configured": true,
                    "vault_kdf_salt": v["vault_kdf_salt"],
                    "vault_key_check": v["vault_key_check"],
                    "updated_at": 1700000000000_i64
                });
                guard.vault_params = Some(stored.clone());
                (200, stored)
            }
        }
        ("GET", p) if p.starts_with("/v1/items/") && p.ends_with("/revisions") => {
            let item_id = p
                .trim_start_matches("/v1/items/")
                .trim_end_matches("/revisions");
            if guard.revisions.contains_key(item_id) || guard.items.contains_key(item_id) {
                let revs = guard.revisions.get(item_id).cloned().unwrap_or_default();
                (200, json!({ "item_id": item_id, "revisions": revs }))
            } else {
                (404, json!({ "error": "Item not found" }))
            }
        }
        ("GET", "/v1/auth/vault/params") => match &guard.vault_params {
            Some(v) => (200, v.clone()),
            None => (
                200,
                json!({
                    "configured": false,
                    "vault_kdf_salt": null,
                    "vault_key_check": null,
                    "updated_at": null
                }),
            ),
        },
        ("POST", "/v1/sync/push") => {
            if let Some(status) = guard.push_override_statuses.pop_front() {
                return (
                    status,
                    json!({ "error": format!("simulated status {status}") }),
                );
            }
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let mutations = v["mutations"].as_array().cloned().unwrap_or_default();
            let mut results = Vec::new();
            let mut conflicts = Vec::new();
            for m in mutations {
                guard.last_seq += 1;
                let seq = guard.last_seq;
                let cid = m["client_mutation_id"].as_str().unwrap_or("");
                let eid = m["entity_id"].as_str().unwrap_or("").to_string();
                let rev = m["base_revision"].as_u64().unwrap_or(0) + 1;
                let etype = m["entity_type"].as_str().unwrap_or("item");
                let op = m["op"].as_str().unwrap_or("upsert");
                if guard.enforce_item_revision_conflict && etype == "item" {
                    if op == "delete" {
                        let permanent = m["permanent"].as_bool().unwrap_or(false);
                        let base_rev = m.get("base_revision").and_then(Value::as_u64);
                        if permanent {
                            guard.items.remove(&eid);
                            results.push(json!({
                                "client_mutation_id": cid,
                                "status": "applied",
                                "replayed": false,
                                "entity_type": "item",
                                "entity_id": eid,
                                "op": "delete",
                                "permanent": true,
                                "deleted_at": 1_700_000_000_999_i64,
                                "seq": seq
                            }));
                        } else if let Some(existing) = guard.items.get_mut(&eid) {
                            let existing_rev = existing["revision"].as_u64().unwrap_or(1);
                            if base_rev != Some(existing_rev) {
                                let conflict_res = json!({
                                    "client_mutation_id": cid,
                                    "status": "conflict",
                                    "replayed": false,
                                    "entity_type": "item",
                                    "entity_id": eid,
                                    "op": "delete",
                                    "seq": seq,
                                    "base_revision": base_rev,
                                    "current_revision": existing_rev,
                                    "current_item": existing.clone()
                                });
                                conflicts.push(conflict_res.clone());
                                results.push(conflict_res);
                            } else {
                                let next_rev = if existing["deleted_at"].is_null() {
                                    existing_rev + 1
                                } else {
                                    existing_rev
                                };
                                let deleted_at = existing["deleted_at"]
                                    .as_i64()
                                    .unwrap_or(1_700_000_000_999_i64);
                                existing["revision"] = json!(next_rev);
                                existing["deleted_at"] = json!(deleted_at);
                                existing["updated_at"] = json!(deleted_at);
                                results.push(json!({
                                    "client_mutation_id": cid,
                                    "status": "applied",
                                    "replayed": false,
                                    "entity_type": "item",
                                    "entity_id": eid,
                                    "op": "delete",
                                    "permanent": false,
                                    "revision": next_rev,
                                    "deleted_at": deleted_at,
                                    "seq": seq
                                }));
                            }
                        }
                        continue;
                    }
                    let data = &m["data"];
                    let base_rev = m.get("base_revision").and_then(Value::as_u64);
                    if let Some(existing) = guard.items.get(&eid).cloned() {
                        let existing_rev = existing["revision"].as_u64().unwrap_or(1);
                        let existing_deleted = !existing["deleted_at"].is_null();
                        let input_clears_deleted =
                            matches!(data.get("deleted_at"), Some(Value::Null));
                        let is_conflict = base_rev != Some(existing_rev)
                            || (existing_deleted && !input_clears_deleted);
                        if is_conflict {
                            let conflict_id = format!("{eid}-conflict-{seq}");
                            let conflict_item = json!({
                                "id": conflict_id,
                                "kind": data.get("kind").and_then(Value::as_str).unwrap_or(existing["kind"].as_str().unwrap_or("markdown")),
                                "mime_type": data.get("mime_type").and_then(Value::as_str).unwrap_or("text/markdown"),
                                "title": data.get("title").and_then(Value::as_str).unwrap_or(""),
                                "content_inline": data.get("content_inline").cloned().unwrap_or(Value::Null),
                                "blob_sha256": data.get("blob_sha256").cloned().unwrap_or(Value::Null),
                                "folder_id": data.get("folder_id").cloned().unwrap_or(Value::Null),
                                "encryption_mode": data.get("encryption_mode").and_then(Value::as_str).unwrap_or("none"),
                                "encryption_meta": data.get("encryption_meta").cloned().unwrap_or(Value::Null),
                                "ai_index_status": data.get("ai_index_status").and_then(Value::as_str).unwrap_or("disabled"),
                                "byte_size": 0,
                                "metadata": data.get("metadata").cloned().unwrap_or_else(|| json!({})),
                                "pinned": data.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                                "revision": 1,
                                "created_at": 1_700_000_001_000_i64,
                                "updated_at": 1_700_000_001_000_i64,
                                "deleted_at": null,
                                "tags": [],
                                "backlinks": [],
                                "outgoing_links": []
                            });
                            guard
                                .items
                                .insert(conflict_id.clone(), conflict_item.clone());
                            let conflict_res = json!({
                                "client_mutation_id": cid,
                                "status": "conflict",
                                "replayed": false,
                                "entity_type": "item",
                                "entity_id": eid,
                                "op": "upsert",
                                "seq": seq,
                                "base_revision": base_rev.unwrap_or(0),
                                "current_revision": existing_rev,
                                "conflict_item_id": conflict_id,
                                "conflict_item": conflict_item,
                                "current_item": existing
                            });
                            conflicts.push(conflict_res.clone());
                            results.push(conflict_res);
                            continue;
                        }
                        let next_rev = existing_rev + 1;
                        let next_deleted = if input_clears_deleted {
                            Value::Null
                        } else {
                            existing["deleted_at"].clone()
                        };
                        let updated_item = json!({
                            "id": eid,
                            "kind": data.get("kind").and_then(Value::as_str).unwrap_or(existing["kind"].as_str().unwrap_or("markdown")),
                            "mime_type": data.get("mime_type").and_then(Value::as_str).unwrap_or(existing["mime_type"].as_str().unwrap_or("text/markdown")),
                            "title": data.get("title").and_then(Value::as_str).unwrap_or(existing["title"].as_str().unwrap_or("")),
                            "content_inline": data.get("content_inline").cloned().unwrap_or_else(|| existing["content_inline"].clone()),
                            "blob_sha256": data.get("blob_sha256").cloned().unwrap_or_else(|| existing["blob_sha256"].clone()),
                            "folder_id": data.get("folder_id").cloned().unwrap_or_else(|| existing["folder_id"].clone()),
                            "encryption_mode": data.get("encryption_mode").and_then(Value::as_str).unwrap_or(existing["encryption_mode"].as_str().unwrap_or("none")),
                            "encryption_meta": data.get("encryption_meta").cloned().unwrap_or_else(|| existing["encryption_meta"].clone()),
                            "ai_index_status": data.get("ai_index_status").and_then(Value::as_str).unwrap_or(existing["ai_index_status"].as_str().unwrap_or("disabled")),
                            "byte_size": existing["byte_size"].as_u64().unwrap_or(0),
                            "metadata": data.get("metadata").cloned().unwrap_or_else(|| existing["metadata"].clone()),
                            "pinned": data.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                            "revision": next_rev,
                            "created_at": existing["created_at"].as_i64().unwrap_or(1_700_000_000_000_i64),
                            "updated_at": 1_700_000_001_000_i64,
                            "deleted_at": next_deleted,
                            "tags": [],
                            "backlinks": [],
                            "outgoing_links": []
                        });
                        guard.items.insert(eid.clone(), updated_item.clone());
                        results.push(json!({
                            "client_mutation_id": cid,
                            "status": "applied",
                            "replayed": false,
                            "entity_type": "item",
                            "entity_id": eid,
                            "op": "upsert",
                            "revision": next_rev,
                            "seq": seq,
                            "item": updated_item
                        }));
                        continue;
                    }
                    let created_item = json!({
                        "id": eid,
                        "kind": data.get("kind").and_then(Value::as_str).unwrap_or("markdown"),
                        "mime_type": data.get("mime_type").and_then(Value::as_str).unwrap_or("text/markdown"),
                        "title": data.get("title").and_then(Value::as_str).unwrap_or(""),
                        "content_inline": data.get("content_inline").cloned().unwrap_or(Value::Null),
                        "blob_sha256": data.get("blob_sha256").cloned().unwrap_or(Value::Null),
                        "folder_id": data.get("folder_id").cloned().unwrap_or(Value::Null),
                        "encryption_mode": data.get("encryption_mode").and_then(Value::as_str).unwrap_or("none"),
                        "encryption_meta": data.get("encryption_meta").cloned().unwrap_or(Value::Null),
                        "ai_index_status": data.get("ai_index_status").and_then(Value::as_str).unwrap_or("disabled"),
                        "byte_size": 0,
                        "metadata": data.get("metadata").cloned().unwrap_or_else(|| json!({})),
                        "pinned": data.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                        "revision": 1,
                        "created_at": 1_700_000_000_000_i64,
                        "updated_at": 1_700_000_000_000_i64,
                        "deleted_at": null,
                        "tags": [],
                        "backlinks": [],
                        "outgoing_links": []
                    });
                    guard.items.insert(eid.clone(), created_item.clone());
                    results.push(json!({
                        "client_mutation_id": cid,
                        "status": "applied",
                        "replayed": false,
                        "entity_type": "item",
                        "entity_id": eid,
                        "op": "upsert",
                        "revision": 1,
                        "seq": seq,
                        "item": created_item
                    }));
                    continue;
                }
                if etype == "item" {
                    guard.items.insert(eid.clone(), m["data"].clone());
                    if op == "upsert" {
                        let revs = guard.revisions.entry(eid.clone()).or_default();
                        let next_rev = (revs.len() as u64) + 1;
                        let mut rev_entry = m["data"].clone();
                        rev_entry["id"] = json!(format!("rev-{eid}-{next_rev}"));
                        rev_entry["item_id"] = json!(eid.clone());
                        rev_entry["revision"] = json!(next_rev);
                        revs.push(rev_entry);
                    }
                }
                results.push(json!({
                    "client_mutation_id": cid,
                    "status": "applied",
                    "replayed": false,
                    "entity_type": etype,
                    "entity_id": eid,
                    "op": op,
                    "revision": rev,
                    "seq": seq
                }));
            }
            (
                200,
                json!({
                    "results": results,
                    "conflicts": conflicts,
                    "latest_seq": guard.last_seq
                }),
            )
        }
        ("GET", "/v1/sync/delta") => {
            let (entries, items) =
                if path.contains("since_seq=0") && !guard.items.contains_key("remote-item-1") {
                    guard.last_seq = guard.last_seq.max(1);
                    let item_id = "remote-item-1".to_string();
                    let item = json!({
                        "id": item_id,
                        "kind": "markdown",
                        "mime_type": "text/markdown",
                        "title": "Remote Pulled Note",
                        "content_inline": "Synced from remote worker",
                        "folder_id": null,
                        "encryption_mode": "none",
                        "ai_index_status": "disabled",
                        "pinned": false,
                        "revision": 1,
                        "created_at": 1700000000000_i64,
                        "updated_at": 1700000000000_i64,
                        "deleted_at": null,
                        "tags": [],
                        "backlinks": [],
                        "outgoing_links": []
                    });
                    guard
                        .items
                        .insert("remote-item-1".to_string(), item.clone());
                    (
                        vec![json!({
                            "seq": 1,
                            "entity_type": "item",
                            "entity_id": "remote-item-1",
                            "op": "upsert",
                            "payload": null,
                            "created_at": 1700000000000_i64
                        })],
                        vec![item],
                    )
                } else {
                    (Vec::new(), Vec::new())
                };
            let seq = guard.last_seq.max(1);
            (
                200,
                json!({
                    "since_seq": 0,
                    "latest_seq": seq,
                    "has_more": false,
                    "entries": entries,
                    "entities": {
                        "items": items,
                        "folders": [],
                        "tags": [],
                        "config": []
                    }
                }),
            )
        }
        ("POST", "/v1/blobs/presign") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let sha = v["sha256"].as_str().unwrap_or("00").to_string();
            let byte_size = v["byte_size"].as_u64().unwrap_or(0);
            let prefix1: String = sha.chars().take(2).collect();
            let prefix2: String = sha.chars().skip(2).take(2).collect();
            let r2_key = format!("blobs/{prefix1}/{prefix2}/{sha}");
            if let Some(threshold) = guard.multipart_threshold_bytes
                && byte_size > threshold
            {
                let part_size = guard.multipart_part_size_bytes.unwrap_or(5 * 1024 * 1024);
                return (
                    200,
                    json!({
                        "exists": false,
                        "deduplicated": false,
                        "sha256": sha,
                        "r2_key": r2_key,
                        "upload_method": "MULTIPART",
                        "upload_url": null,
                        "commit_url": "/v1/blobs/commit",
                        "multipart": {
                            "create_url": "/v1/blobs/multipart/create",
                            "part_size_bytes": part_size,
                            "threshold_bytes": threshold
                        }
                    }),
                );
            }
            (
                200,
                json!({
                    "exists": false,
                    "deduplicated": false,
                    "sha256": sha,
                    "r2_key": r2_key,
                    "upload_method": "PUT",
                    "upload_url": format!("/v1/blobs/upload/{sha}"),
                    "commit_url": "/v1/blobs/commit"
                }),
            )
        }
        ("POST", "/v1/blobs/multipart/create") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let sha = v["sha256"].as_str().unwrap_or("00").to_string();
            let prefix1: String = sha.chars().take(2).collect();
            let prefix2: String = sha.chars().skip(2).take(2).collect();
            let r2_key = format!("blobs/{prefix1}/{prefix2}/{sha}");
            let upload_id = format!("cli-mp-{}", guard.multipart_parts.len() + 1);
            guard.multipart_parts.insert(upload_id.clone(), Vec::new());
            (
                201,
                json!({
                    "deduplicated": false,
                    "exists": false,
                    "upload_id": upload_id,
                    "key": r2_key,
                    "r2_key": r2_key,
                    "sha256": sha
                }),
            )
        }
        ("POST", p) if p.starts_with("/v1/blobs/multipart/") && p.ends_with("/complete") => {
            let upload_id = p
                .trim_start_matches("/v1/blobs/multipart/")
                .trim_end_matches("/complete");
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let sha = v["sha256"].as_str().unwrap_or("00").to_string();
            let mime = v["mime_type"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_string();
            let mut parts = guard.multipart_parts.remove(upload_id).unwrap_or_default();
            parts.sort_by_key(|(num, _)| *num);
            let mut assembled = Vec::new();
            for (_, chunk) in parts {
                assembled.extend_from_slice(&chunk);
            }
            let total_len = assembled.len() as u64;
            guard.blobs.insert(sha.clone(), assembled);
            let prefix1: String = sha.chars().take(2).collect();
            let prefix2: String = sha.chars().skip(2).take(2).collect();
            let r2_key = format!("blobs/{prefix1}/{prefix2}/{sha}");
            (
                200,
                json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "byte_size": total_len,
                    "mime_type": mime
                }),
            )
        }
        ("PUT", p) if p.starts_with("/v1/blobs/upload/") => {
            let sha = p.trim_start_matches("/v1/blobs/upload/");
            let prefix1: String = sha.chars().take(2).collect();
            let prefix2: String = sha.chars().skip(2).take(2).collect();
            let r2_key = format!("blobs/{prefix1}/{prefix2}/{sha}");
            (
                200,
                json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "byte_size": body.len(),
                    "mime_type": "image/png",
                    "deduplicated": false
                }),
            )
        }
        ("POST", "/v1/blobs/commit") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let sha = v["sha256"].as_str().unwrap_or("00").to_string();
            let prefix1: String = sha.chars().take(2).collect();
            let prefix2: String = sha.chars().skip(2).take(2).collect();
            let r2_key = format!("blobs/{prefix1}/{prefix2}/{sha}");
            (
                200,
                json!({
                    "sha256": sha,
                    "r2_key": r2_key,
                    "mime_type": v["mime_type"].as_str().unwrap_or("application/octet-stream"),
                    "byte_size": v["byte_size"].as_u64().unwrap_or(0),
                    "is_encrypted": v["is_encrypted"].as_bool().unwrap_or(false),
                    "thumb_r2_key": null,
                    "created_at": 1700000000000_i64,
                    "deduplicated": false
                }),
            )
        }
        ("POST", "/v1/search") => {
            if !guard.dynamic_search {
                return (
                    200,
                    json!({
                        "query": "remote",
                        "mode": "hybrid",
                        "total": 1,
                        "results": [{
                            "item_id": "remote-item-1",
                            "title": "Remote Pulled Note",
                            "kind": "markdown",
                            "snippet": "Synced from remote worker",
                            "score": 0.99,
                            "sources": ["fts", "vector"]
                        }]
                    }),
                );
            }
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let q = v["query"].as_str().unwrap_or("");
            let mode = v["mode"].as_str().unwrap_or("hybrid");
            if !matches!(mode, "hybrid" | "keyword" | "semantic") {
                return (400, json!({ "error": format!("invalid mode: {mode}") }));
            }
            let mode_used = match mode {
                "keyword" => "fts5_only",
                "semantic" => "semantic_only",
                _ => "hybrid",
            };
            let folder_filter = v["folder_id"].as_str();
            let kind_filter = v["kind"].as_str();
            let limit = v["limit"].as_u64().unwrap_or(20) as usize;
            let offset = v["offset"].as_u64().unwrap_or(0) as usize;
            let mut results = Vec::new();
            for (id, item) in &guard.items {
                if item["encryption_mode"].as_str() == Some("e2ee_v1") {
                    continue;
                }
                if let Some(fid) = folder_filter
                    && item["folder_id"].as_str() != Some(fid)
                {
                    continue;
                }
                if let Some(k) = kind_filter
                    && item["kind"].as_str() != Some(k)
                {
                    continue;
                }
                results.push(json!({
                    "item_id": id,
                    "title": item["title"].as_str().unwrap_or(""),
                    "kind": item["kind"].as_str().unwrap_or("markdown"),
                    "mime_type": item["mime_type"].as_str().unwrap_or("text/markdown"),
                    "folder_id": item["folder_id"].clone(),
                    "snippet": item["content_inline"].as_str().unwrap_or(""),
                    "score": 0.85,
                    "fts_rank": if mode == "semantic" { Value::Null } else { json!(1) },
                    "vector_rank": if mode == "keyword" { Value::Null } else { json!(1) },
                    "vector_score": if mode == "keyword" { Value::Null } else { json!(0.9) },
                    "tags": [],
                    "created_at": 1700000000000_i64,
                    "updated_at": 1700000000000_i64
                }));
            }
            let total = results.len();
            let page: Vec<Value> = results.into_iter().skip(offset).take(limit).collect();
            (
                200,
                json!({
                    "query": q,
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
        ("GET", "/v1/graph") => {
            let query = path.split_once('?').map_or("", |(_, q)| q);
            let folder_filter = query
                .split('&')
                .find_map(|p| p.strip_prefix("folder_id="))
                .filter(|s| !s.is_empty());
            let base = guard
                .remote_graph
                .clone()
                .unwrap_or_else(|| json!({ "nodes": [], "edges": [] }));
            if let Some(fid) = folder_filter {
                let nodes: Vec<Value> = base["nodes"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|n| n["folder_id"].as_str() == Some(fid))
                    .collect();
                let ids: std::collections::HashSet<String> = nodes
                    .iter()
                    .filter_map(|n| n["id"].as_str().map(ToOwned::to_owned))
                    .collect();
                let edges: Vec<Value> = base["edges"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| {
                        e["source"].as_str().is_some_and(|s| ids.contains(s))
                            && e["target"].as_str().is_some_and(|t| ids.contains(t))
                    })
                    .collect();
                (200, json!({ "nodes": nodes, "edges": edges }))
            } else {
                (200, base)
            }
        }
        ("GET", p) if p.starts_with("/v1/ai/reindex/") => {
            let item_id = p.trim_start_matches("/v1/ai/reindex/");
            if let Some(status) = guard.ai_statuses.get(item_id) {
                (200, status.clone())
            } else {
                (404, json!({ "error": "Item not found" }))
            }
        }
        ("POST", p) if p.starts_with("/v1/ai/reindex/") => {
            let item_id = p.trim_start_matches("/v1/ai/reindex/");
            if guard.ai_statuses.contains_key(item_id) {
                (
                    202,
                    json!({
                        "item_id": item_id,
                        "queued": true,
                        "ai_index_status": "pending"
                    }),
                )
            } else {
                (404, json!({ "error": "Item not found" }))
            }
        }
        ("POST", "/v1/shares") => {
            let v: Value = serde_json::from_str(body).unwrap_or_default();
            let slug = v["slug"].as_str().unwrap_or("demo-slug").to_string();
            let share = json!({
                "slug": slug,
                "item_id": v["item_id"],
                "has_password": v["password"].is_string(),
                "expires_at": null,
                "allow_download": v["allow_download"].as_bool().unwrap_or(true),
                "created_at": 1700000000000_i64,
                "revoked_at": null,
                "share_url": format!("/s/{}", v["slug"].as_str().unwrap_or("demo-slug"))
            });
            guard.shares.insert(
                v["slug"].as_str().unwrap_or("demo-slug").to_string(),
                share.clone(),
            );
            (201, share)
        }
        ("GET", "/v1/shares") => {
            let shares: Vec<Value> = guard.shares.values().cloned().collect();
            (200, json!({ "shares": shares }))
        }
        ("DELETE", p) if p.starts_with("/v1/shares/") => {
            let slug = p.trim_start_matches("/v1/shares/").to_string();
            guard.shares.remove(&slug);
            (
                200,
                json!({ "ok": true, "slug": slug, "revoked_at": 1700000000000_i64 }),
            )
        }
        ("GET", p) if p.starts_with("/s/") => {
            let slug = p.trim_start_matches("/s/");
            if let Some(s) = guard.shares.get(slug) {
                (
                    200,
                    json!({
                        "slug": slug,
                        "allow_download": s["allow_download"],
                        "expires_at": s["expires_at"],
                        "item": {
                            "id": s["item_id"],
                            "title": "Shared Note",
                            "kind": "markdown",
                            "content_inline": "Public shared content"
                        }
                    }),
                )
            } else {
                (404, json!({ "error": "share not found" }))
            }
        }
        _ => (404, json!({ "error": "not found", "route": route })),
    }
}

#[test]
fn cli_crud_search_ls_export_and_format_slices() {
    let env = TestEnv::new();

    let (ok, md_res, err) = env.run_cli(&[
        "new",
        "Tokyo Trip",
        "--kind",
        "markdown",
        "--content",
        "Line 1: Tokyo Tower\nLine 2: 東京筆記\nLine 3: [[Shibuya]]",
        "--tag",
        "travel",
    ]);
    assert!(ok, "cli new md failed: {err}");
    let md_id = md_res["id"].as_str().expect("md id").to_string();

    let (ok, json_res, err) = env.run_cli(&[
        "new",
        "Books",
        "--kind",
        "json",
        "--content",
        r#"{"items":[{"name":"Dune","rating":5},{"name":"Solaris","rating":4}]}"#,
    ]);
    assert!(ok, "cli new json failed: {err}");
    let json_id = json_res["id"].as_str().expect("json id").to_string();

    let (ok, xml_res, err) = env.run_cli(&[
        "new",
        "Catalog",
        "--kind",
        "xml",
        "--content",
        r#"<catalog><book id="b1">Rust</book><book id="b2">Swift</book></catalog>"#,
    ]);
    assert!(ok, "cli new xml failed: {err}");
    let xml_id = xml_res["id"].as_str().expect("xml id").to_string();

    let (ok, slice_md, err) = env.run_cli(&["get", &md_id, "--lines", "1-2"]);
    assert!(ok, "get lines failed: {err}");
    assert!(
        slice_md["content"]
            .as_str()
            .unwrap_or("")
            .contains("Tokyo Tower")
            && !slice_md["content"]
                .as_str()
                .unwrap_or("")
                .contains("Shibuya")
    );

    let (ok, slice_json, err) = env.run_cli(&["get", &json_id, "--jsonpath", "$.items[*].name"]);
    assert!(ok, "get jsonpath failed: {err}");
    assert_eq!(slice_json["matches"], json!(["Dune", "Solaris"]));

    let (ok, slice_xml, err) = env.run_cli(&["get", &xml_id, "--xpath", "//book/@id"]);
    assert!(ok, "get xpath failed: {err}");
    assert_eq!(slice_xml["matches"].as_array().map(Vec::len), Some(2));

    let (ok, edit_res, err) = env.run_cli(&[
        "edit",
        &md_id,
        "--append",
        "\nLine 4: Ramen",
        "--add-tag",
        "food",
        "--pin",
    ]);
    assert!(ok, "edit failed: {err}");
    assert_eq!(edit_res["revision"], 2);
    assert_eq!(edit_res["pinned"], true);

    let (ok, fts_res, err) = env.run_cli(&["search", "Ramen"]);
    assert!(ok, "search failed: {err}");
    assert!(!fts_res["results"].as_array().expect("results").is_empty());

    let (ok, cjk_res, err) = env.run_cli(&["search", "東京"]);
    assert!(ok, "cjk search failed: {err}");
    assert!(!cjk_res["results"].as_array().expect("results").is_empty());

    let (ok, ls_items, err) = env.run_cli(&["ls"]);
    assert!(ok, "ls failed: {err}");
    assert_eq!(ls_items["items"].as_array().map(Vec::len), Some(3));

    let (ok, ls_tags, err) = env.run_cli(&["ls", "tags"]);
    assert!(ok, "ls tags failed: {err}");
    assert!(ls_tags["tags"].as_array().map(Vec::len).unwrap_or(0) >= 2);

    let (ok, ls_outbox, err) = env.run_cli(&["ls", "outbox"]);
    assert!(ok, "ls outbox failed: {err}");
    assert!(ls_outbox["count"].as_u64().unwrap_or(0) >= 4);

    let export_dir = env.dir.path().join("exported");
    let export_str = export_dir.to_string_lossy().to_string();
    let (ok, export_res, err) = env.run_cli(&["export", &export_str, "--format", "files"]);
    assert!(ok, "export files failed: {err}");
    assert_eq!(export_res["exported_count"], 3);
    assert!(std::fs::read_dir(&export_dir).expect("read_dir").count() >= 3);

    let (ok, raw_json, err) = env.run_cli_raw(&["export", "-", "--format", "json"]);
    assert!(ok, "export json failed: {err}");
    let bundle: Value = serde_json::from_str(&raw_json).expect("json bundle");
    assert_eq!(bundle["items"].as_array().map(Vec::len), Some(3));
}

#[test]
fn cli_sync_push_share_and_auth_with_mock_server() {
    let env = TestEnv::new();
    let (url, state, _handle) = spawn_mock_server();

    let (ok, login_res, err) = env.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--username",
        "owner",
        "--password",
        "secret123",
        "--device-name",
        "cli-test",
    ]);
    assert!(ok, "auth login failed: {err}");
    assert_eq!(login_res["token_id"], "tok_login_1");

    let (ok, status_res, err) = env.run_cli(&["auth", "status"]);
    assert!(ok, "auth status failed: {err}");
    assert_eq!(status_res["authenticated"], true);

    let (ok, tok_res, err) = env.run_cli(&[
        "auth",
        "tokens",
        "create",
        "--name",
        "local-mcp",
        "--type",
        "mcp",
        "--scope",
        "read",
    ]);
    assert!(ok, "tokens create failed: {err}");
    let created_id = tok_res["id"].as_str().expect("token id").to_string();

    let (ok, list_tok, err) = env.run_cli(&["auth", "tokens", "list"]);
    assert!(ok, "tokens list failed: {err}");
    assert_eq!(list_tok["tokens"].as_array().map(Vec::len), Some(1));

    let (ok, _, err) = env.run_cli(&["auth", "tokens", "revoke", &created_id]);
    assert!(ok, "tokens revoke failed: {err}");

    let (ok, vault_res, err) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "correct-horse-battery",
        "--interactive-kdf",
        "--sync-remote",
    ]);
    assert!(ok, "vault setup failed: {err}");
    assert!(vault_res["recovery_key_mnemonic"].as_str().is_some());

    let (ok, _, err) = env.run_cli(&["auth", "set-pin", "--pin", "2468"]);
    assert!(ok, "set pin failed: {err}");
    let (ok, pin_res, err) = env.run_cli(&["auth", "verify-pin", "--pin", "2468"]);
    assert!(ok, "verify pin failed: {err}");
    assert_eq!(pin_res["valid"], true);

    let sample_file = env.dir.path().join("photo.png");
    std::fs::write(&sample_file, b"PNG_FAKE_BINARY_PAYLOAD").expect("write png");
    let sample_str = sample_file.to_string_lossy().to_string();
    let (ok, push_res, err) = env.run_cli(&["push", &sample_str, "--title", "Sample Image"]);
    assert!(ok, "cli push file failed: {err}");
    let pushed_item_id = push_res["id"].as_str().expect("item id").to_string();
    assert_eq!(push_res["kind"], "image");
    assert!(push_res["blob_sha256"].as_str().is_some());

    let (ok, sync_res, err) = env.run_cli(&["sync"]);
    assert!(ok, "cli sync failed: {err}");
    assert!(sync_res["pushed_acked"].as_u64().unwrap_or(0) >= 1);
    assert!(sync_res["pulled_changes"].as_u64().unwrap_or(0) >= 1);

    let (ok, remote_search, err) = env.run_cli(&["search", "remote", "--remote"]);
    assert!(ok, "remote search failed: {err}");
    assert_eq!(remote_search["total"], 1);

    let (ok, share_res, err) = env.run_cli(&[
        "share",
        "create",
        &pushed_item_id,
        "--slug",
        "demo-share",
        "--allow-download",
    ]);
    assert!(ok, "share create failed: {err}");
    assert_eq!(share_res["slug"], "demo-share");

    let (ok, share_ls, err) = env.run_cli(&["share", "ls"]);
    assert!(ok, "share ls failed: {err}");
    assert_eq!(share_ls["shares"].as_array().map(Vec::len), Some(1));

    let (ok, share_view, err) = env.run_cli(&["share", "get", "demo-share"]);
    assert!(ok, "share get failed: {err}");
    assert_eq!(share_view["slug"], "demo-share");

    let (ok, _, err) = env.run_cli(&["share", "revoke", "demo-share"]);
    assert!(ok, "share revoke failed: {err}");

    let (ok, _, err) = env.run_cli(&["auth", "logout"]);
    assert!(ok, "auth logout failed: {err}");

    let reqs = &state.lock().expect("lock").requests;
    assert!(
        reqs.iter()
            .any(|(m, p, _)| m == "PUT" && p.starts_with("/v1/blobs/"))
    );
}

#[test]
fn mcp_stdio_protocol_tools_resources_slices_and_outbox() {
    let env = TestEnv::new();
    let mut mcp = McpSession::spawn(&env, &[], &[]);

    let init = mcp.request(
        1,
        "initialize",
        Some(json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "1.0" }
        })),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "typica");

    mcp.send_notification("notifications/initialized", None);

    let ping = mcp.request(2, "ping", None);
    assert_eq!(ping["id"], 2);
    assert!(ping["result"].is_object());

    let tools_list = mcp.request(3, "tools/list", None);
    let tools = tools_list["result"]["tools"]
        .as_array()
        .expect("tools array");
    let delete_tool = tools
        .iter()
        .find(|t| t["name"] == "delete_item")
        .expect("delete_item tool definition");
    assert!(
        delete_tool["inputSchema"]["properties"]
            .get("permanent")
            .is_none(),
        "delete_item must not expose permanent property"
    );
    assert_eq!(delete_tool["annotations"]["destructiveHint"], false);
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "create_item",
            "delete_item",
            "get_backlinks",
            "get_item",
            "list_folders",
            "list_items",
            "list_revisions",
            "list_tags",
            "read_item_slice",
            "restore_revision",
            "search_items",
            "update_item",
        ]
    );

    let res_list = mcp.request(4, "resources/list", None);
    assert_eq!(res_list["result"]["resources"][0]["uri"], "typica://recent");
    let tpl_list = mcp.request(5, "resources/templates/list", None);
    let tpl_uris: Vec<&str> = tpl_list["result"]["resourceTemplates"]
        .as_array()
        .expect("templates")
        .iter()
        .filter_map(|t| t["uriTemplate"].as_str())
        .collect();
    assert!(tpl_uris.contains(&"typica://items/{id}"));
    assert!(tpl_uris.contains(&"typica://folders/{id}"));

    let (is_err, created_target) = mcp.call_tool(
        6,
        "create_item",
        json!({
            "title": "Architecture Spec",
            "kind": "markdown",
            "content_inline": "Alpha\nBeta\nGamma\nDelta",
            "tags": ["arch"]
        }),
    );
    assert!(!is_err, "create_item failed: {created_target}");
    let target_id = created_target["id"].as_str().expect("id").to_string();

    let source_body = format!("Refers to [[{target_id}]]");
    let (is_err, created_source) = mcp.call_tool(
        7,
        "create_item",
        json!({
            "title": "Implementation Notes",
            "kind": "markdown",
            "content_inline": source_body
        }),
    );
    assert!(!is_err);
    let source_id = created_source["id"]
        .as_str()
        .expect("source id")
        .to_string();

    let (is_err, backlinks) = mcp.call_tool(8, "get_backlinks", json!({ "id": target_id }));
    assert!(!is_err);
    assert_eq!(backlinks["backlinks"][0]["item"]["id"], source_id);

    let (is_err, updated) = mcp.call_tool(
        9,
        "update_item",
        json!({
            "id": target_id,
            "mode": "replace_range",
            "start_line": 2,
            "end_line": 2,
            "content": "BetaUpdated",
            "tags": ["arch", "core"]
        }),
    );
    assert!(!is_err, "update failed: {updated}");
    assert_eq!(updated["revision"], 2);

    let (is_err, paged) = mcp.call_tool(
        10,
        "get_item",
        json!({ "id": target_id, "offset": 0, "limit": 10 }),
    );
    assert!(!is_err);
    assert_eq!(paged["truncated"], true);
    assert_eq!(paged["next_offset"], 10);

    let (is_err, jsonl_created) = mcp.call_tool(
        11,
        "create_item",
        json!({
            "title": "Logs",
            "kind": "jsonl",
            "content_inline": "{\"lvl\":\"info\",\"msg\":\"boot\",\"n\":1}\n{\"lvl\":\"error\",\"msg\":\"oom\",\"n\":2}\n{\"lvl\":\"error\",\"msg\":\"timeout\",\"n\":3}"
        }),
    );
    assert!(!is_err);
    let jsonl_id = jsonl_created["id"].as_str().expect("jsonl id").to_string();

    let (is_err, jsonl_slice) = mcp.call_tool(
        12,
        "read_item_slice",
        json!({
            "id": jsonl_id,
            "mode": "jsonl",
            "filters": [{ "field": "lvl", "op": "eq", "value": "error" }],
            "fields": ["msg", "n"],
            "offset": 0,
            "limit": 1
        }),
    );
    assert!(!is_err, "jsonl slice failed: {jsonl_slice}");
    assert_eq!(jsonl_slice["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(jsonl_slice["rows"][0]["msg"], "oom");

    let (is_err, json_created) = mcp.call_tool(
        13,
        "create_item",
        json!({
            "title": "Settings",
            "kind": "json",
            "content_inline": r#"{"theme":"nord","tab_size":2}"#
        }),
    );
    assert!(!is_err);
    let json_id = json_created["id"].as_str().expect("json id").to_string();
    let (is_err, patched_json) = mcp.call_tool(
        14,
        "update_item",
        json!({
            "id": json_id,
            "mode": "json_patch",
            "patch": [{ "op": "replace", "path": "/tab_size", "value": 4 }]
        }),
    );
    assert!(!is_err, "json_patch failed: {patched_json}");
    let (is_err, jsonpath_slice) = mcp.call_tool(
        15,
        "read_item_slice",
        json!({ "id": json_id, "mode": "jsonpath", "jsonpath": "$.tab_size" }),
    );
    assert!(!is_err);
    assert_eq!(jsonpath_slice["matches"], json!([4]));

    let (is_err, revs) = mcp.call_tool(16, "list_revisions", json!({ "id": target_id }));
    assert!(!is_err);
    assert_eq!(revs["revisions"][0]["actor"], "mcp:stdio");

    let (is_err, restored) = mcp.call_tool(
        17,
        "restore_revision",
        json!({ "id": target_id, "revision": 1 }),
    );
    assert!(!is_err);
    assert_eq!(restored["revision"], 3);

    let (is_err, tags_list) = mcp.call_tool(18, "list_tags", json!({}));
    assert!(!is_err);
    assert!(!tags_list["tags"].as_array().expect("tags").is_empty());

    let read_recent = mcp.request(
        19,
        "resources/read",
        Some(json!({ "uri": "typica://recent" })),
    );
    assert!(
        read_recent["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Architecture Spec")
    );

    let item_uri = format!("typica://items/{target_id}");
    let read_item = mcp.request(20, "resources/read", Some(json!({ "uri": item_uri })));
    assert!(
        read_item["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Alpha")
    );

    let read_folder = mcp.request(
        21,
        "resources/read",
        Some(json!({ "uri": "typica://folders/root" })),
    );
    assert!(
        read_folder["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains(&target_id)
    );

    let (perm_err, perm_resp) = mcp.call_tool(
        22,
        "delete_item",
        json!({ "id": source_id, "permanent": true }),
    );
    assert!(
        perm_err,
        "permanent deletion must be rejected via MCP: {perm_resp}"
    );

    let (still_exists_err, still_exists) =
        mcp.call_tool(23, "get_item", json!({ "id": source_id }));
    assert!(
        !still_exists_err,
        "rejected permanent delete must leave item untouched: {still_exists}"
    );
    assert_eq!(still_exists["id"], source_id);

    let (is_err, deleted) = mcp.call_tool(24, "delete_item", json!({ "id": source_id }));
    assert!(!is_err, "soft delete failed: {deleted}");
    assert_eq!(deleted["ok"], true);
    assert_eq!(deleted["permanent"], false);

    mcp.close();

    let storage = Storage::open(env.db_path()).expect("open db");
    let deleted_item = storage
        .get_item(&source_id)
        .expect("get soft-deleted item")
        .expect("soft-deleted item must remain in storage");
    assert!(
        deleted_item.deleted_at.is_some(),
        "delete_item must set deleted_at instead of purging"
    );
    let revisions = storage
        .list_item_revisions(&source_id)
        .expect("list revisions for soft-deleted item");
    assert!(
        revisions.len() >= 2,
        "revision history must remain recoverable after soft delete"
    );
    let pending = storage.count_outbox_pending().expect("outbox");
    assert!(
        pending >= 6,
        "expected MCP edits to enqueue outbox mutations"
    );
}

#[test]
fn mcp_stdio_e2ee_vault_isolation_and_explicit_unlock() {
    let env = TestEnv::new();
    let passphrase = "vault-secret-passphrase";
    let storage = Storage::open(env.db_path()).expect("open db");
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault setup");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");

    let vault_folder = storage
        .create_folder(
            FolderCreate {
                id: Some("vault-folder-1".to_string()),
                parent_id: None,
                name: "Private Vault".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("vault folder");

    let encrypted = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "vault-item-1",
        "Secret Title",
        Some("TopSecretVaultPhrase99"),
    )
    .expect("encrypt item");

    storage
        .create_item(
            ItemCreate {
                id: Some("vault-item-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: encrypted.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(vault_folder.id.clone()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&encrypted.encryption_meta).expect("enc meta json"),
                ),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .expect("create vault item");
    drop(storage);

    let mut locked_mcp = McpSession::spawn(&env, &[], &[("TYPICA_VAULT_PASSPHRASE", passphrase)]);
    let _ = locked_mcp.request(1, "initialize", Some(json!({})));

    let (is_err, search_locked) = locked_mcp.call_tool(
        2,
        "search_items",
        json!({ "query": "TopSecretVaultPhrase99" }),
    );
    assert!(!is_err);
    assert_eq!(search_locked["results"].as_array().map(Vec::len), Some(0));

    let (is_err, list_locked) = locked_mcp.call_tool(3, "list_items", json!({}));
    assert!(!is_err);
    assert_eq!(list_locked["items"].as_array().map(Vec::len), Some(0));

    let (is_err, folders_locked) = locked_mcp.call_tool(4, "list_folders", json!({}));
    assert!(!is_err);
    assert_eq!(folders_locked["folders"].as_array().map(Vec::len), Some(0));

    let (is_err, get_locked) = locked_mcp.call_tool(5, "get_item", json!({ "id": "vault-item-1" }));
    assert!(is_err, "locked MCP must reject E2EE get_item: {get_locked}");

    let (is_err, create_in_vault) = locked_mcp.call_tool(
        6,
        "create_item",
        json!({
            "kind": "markdown",
            "title": "Blocked",
            "content_inline": "nope",
            "folder_id": "vault-folder-1"
        }),
    );
    assert!(
        is_err,
        "locked MCP must block creating item in vault folder: {create_in_vault}"
    );

    let res_vault_item = locked_mcp.request(
        7,
        "resources/read",
        Some(json!({ "uri": "typica://items/vault-item-1" })),
    );
    assert!(res_vault_item.get("error").is_some());

    let res_recent = locked_mcp.request(
        8,
        "resources/read",
        Some(json!({ "uri": "typica://recent" })),
    );
    assert!(
        !res_recent["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("vault-item-1")
    );

    locked_mcp.close();

    let wrong_status = Command::new(bin_path())
        .arg("--config-dir")
        .arg(env.config_dir())
        .arg("--db")
        .arg(env.db_path())
        .arg("--blobs-dir")
        .arg(env.blobs_dir())
        .arg("mcp")
        .arg("--stdio")
        .arg("--unlock-vault")
        .arg("--vault-passphrase")
        .arg("wrong-passphrase")
        .stdin(Stdio::null())
        .status()
        .expect("run wrong passphrase");
    assert!(!wrong_status.success());

    let mut unlocked_mcp = McpSession::spawn(
        &env,
        &["--unlock-vault", "--vault-passphrase", passphrase],
        &[],
    );
    let _ = unlocked_mcp.request(1, "initialize", Some(json!({})));

    let (is_err, search_unlocked) = unlocked_mcp.call_tool(
        2,
        "search_items",
        json!({ "query": "TopSecretVaultPhrase99" }),
    );
    assert!(!is_err, "unlocked search failed: {search_unlocked}");
    assert_eq!(search_unlocked["results"][0]["item_id"], "vault-item-1");

    let (is_err, get_unlocked) =
        unlocked_mcp.call_tool(3, "get_item", json!({ "id": "vault-item-1" }));
    assert!(!is_err, "unlocked get_item failed: {get_unlocked}");
    assert_eq!(get_unlocked["title"], "Secret Title");
    assert_eq!(get_unlocked["content_inline"], "TopSecretVaultPhrase99");

    let (is_err, updated_vault) = unlocked_mcp.call_tool(
        4,
        "update_item",
        json!({
            "id": "vault-item-1",
            "mode": "append",
            "content": "\nAddedVaultToken88"
        }),
    );
    assert!(!is_err, "unlocked update failed: {updated_vault}");

    let (is_err, search_updated) =
        unlocked_mcp.call_tool(5, "search_items", json!({ "query": "AddedVaultToken88" }));
    assert!(!is_err);
    assert_eq!(search_updated["results"][0]["item_id"], "vault-item-1");

    unlocked_mcp.close();

    let storage = Storage::open(env.db_path()).expect("reopen db");
    let raw_item = storage
        .get_item("vault-item-1")
        .expect("vault item")
        .expect("exists");
    assert_eq!(raw_item.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw_item.title, "[Encrypted]");
    let fts_hits = storage
        .search_fts(&typica_storage::LocalSearchQuery {
            query: "AddedVaultToken88".to_string(),
            kinds: Vec::new(),
            folder_id: None,
            tags: Vec::new(),
            date_field: Default::default(),
            date_from: None,
            date_to: None,
            limit: 10,
            offset: 0,
        })
        .expect("fts");
    assert!(
        fts_hits.results.is_empty(),
        "plaintext of E2EE item must never leak into SQLite FTS5"
    );
    assert_ne!(SyncOp::Delete, SyncOp::Upsert);
}

#[test]
fn mcp_stdio_folder_scope_and_xml_slice_isolation() {
    let env = TestEnv::new();
    let storage = Storage::open(env.db_path()).expect("open db");
    let scoped = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-allowed".to_string()),
                parent_id: None,
                name: "Allowed".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("allowed folder");
    let other = storage
        .create_folder(
            FolderCreate {
                id: Some("folder-other".to_string()),
                parent_id: None,
                name: "Other".to_string(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("other folder");

    storage
        .create_item(
            ItemCreate {
                id: Some("item-allowed-xml".to_string()),
                kind: ItemKind::Xml,
                title: Some("Scoped XML".to_string()),
                content_inline: Some("<doc><entry id=\"1\">OK</entry></doc>".to_string()),
                blob_sha256: None,
                mime_type: Some("application/xml".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(scoped.id),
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
        .expect("allowed item");
    storage
        .create_item(
            ItemCreate {
                id: Some("item-outside".to_string()),
                kind: ItemKind::Markdown,
                title: Some("Outside".to_string()),
                content_inline: Some("Hidden outside scope".to_string()),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some(other.id),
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
        .expect("outside item");
    drop(storage);

    let mut mcp = McpSession::spawn(&env, &["--folder-scope", "folder-allowed"], &[]);
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, xml_slice) = mcp.call_tool(
        2,
        "read_item_slice",
        json!({ "id": "item-allowed-xml", "mode": "xml", "xpath": "//entry/@id" }),
    );
    assert!(!is_err, "xml slice failed: {xml_slice}");
    assert_eq!(xml_slice["matches"], json!(["1"]));

    let (is_err, outside_get) = mcp.call_tool(3, "get_item", json!({ "id": "item-outside" }));
    assert!(is_err, "outside folder item must be denied: {outside_get}");

    let (is_err, list_res) = mcp.call_tool(4, "list_items", json!({}));
    assert!(!is_err);
    assert_eq!(list_res["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_res["items"][0]["id"], "item-allowed-xml");

    mcp.close();
}

#[test]
fn cli_vault_setup_preserves_credentials_on_repeat_or_remote_rejection() {
    let env = TestEnv::new();
    let (url, state, _handle) = spawn_mock_server();

    let (ok, _, err) = env.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--token",
        "pat_vault_test",
    ]);
    assert!(ok, "login failed: {err}");

    let (ok, first_setup, err) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "initial-cli-pass",
        "--interactive-kdf",
        "--sync-remote",
    ]);
    assert!(ok, "first vault-setup failed: {err}");
    let orig_salt = first_setup["vault_kdf_salt"]
        .as_str()
        .expect("salt")
        .to_string();
    let orig_check = first_setup["vault_key_check"]
        .as_str()
        .expect("check")
        .to_string();

    let (ok, _, _) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "second-cli-pass",
        "--interactive-kdf",
    ]);
    assert!(
        !ok,
        "repeated vault-setup without --overwrite must be rejected"
    );

    let storage = Storage::open(env.db_path()).expect("open db");
    assert_eq!(
        storage
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .as_deref(),
        Some(orig_salt.as_str())
    );
    assert_eq!(
        storage
            .get_sync_state("vault_key_check")
            .expect("check")
            .as_deref(),
        Some(orig_check.as_str())
    );
    drop(storage);

    let env_remote_conflict = TestEnv::new();
    let (ok, _, err) = env_remote_conflict.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--token",
        "pat_vault_test_2",
    ]);
    assert!(ok, "login 2 failed: {err}");

    let (ok, _, _) = env_remote_conflict.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "conflict-pass",
        "--interactive-kdf",
        "--sync-remote",
    ]);
    assert!(
        !ok,
        "remote 409 conflict without overwrite must fail local setup"
    );
    let conflict_storage = Storage::open(env_remote_conflict.db_path()).expect("open conflict db");
    assert!(
        conflict_storage
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .is_none()
    );
    assert!(
        conflict_storage
            .get_sync_state("vault_key_check")
            .expect("check")
            .is_none()
    );
    drop(conflict_storage);

    let (ok, _, err) = env.run_cli(&["auth", "logout", "--local-only"]);
    assert!(ok, "logout failed: {err}");
    let (ok, _, _) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "overwrite-failed-remote",
        "--interactive-kdf",
        "--sync-remote",
        "--overwrite",
    ]);
    assert!(!ok, "remote auth failure during overwrite must fail");
    let after_remote_fail = Storage::open(env.db_path()).expect("reopen db");
    assert_eq!(
        after_remote_fail
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .as_deref(),
        Some(orig_salt.as_str())
    );
    assert_eq!(
        after_remote_fail
            .get_sync_state("vault_key_check")
            .expect("check")
            .as_deref(),
        Some(orig_check.as_str())
    );

    after_remote_fail
        .create_folder(
            FolderCreate {
                id: Some("cli-vault-folder".to_string()),
                parent_id: None,
                name: "CliVault".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("vault folder");
    drop(after_remote_fail);

    let (ok, _, err) = env.run_cli(&[
        "new",
        "Encrypted Note",
        "--folder",
        "cli-vault-folder",
        "--content",
        "SecretBody",
        "--vault-passphrase",
        "initial-cli-pass",
    ]);
    assert!(ok, "new vault note failed: {err}");

    let (ok, _, _) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "overwrite-with-items",
        "--interactive-kdf",
        "--overwrite",
    ]);
    assert!(
        !ok,
        "vault-setup --overwrite must fail when encrypted items exist"
    );
    let verify_preserved = Storage::open(env.db_path()).expect("verify preserved");
    assert_eq!(
        verify_preserved
            .get_sync_state("vault_kdf_salt")
            .expect("salt")
            .as_deref(),
        Some(orig_salt.as_str())
    );
    assert_eq!(
        verify_preserved
            .get_sync_state("vault_key_check")
            .expect("check")
            .as_deref(),
        Some(orig_check.as_str())
    );
    let _ = state.lock().expect("lock").requests.len();
}

#[test]
fn cli_and_mcp_encrypt_items_moved_into_vault_and_preserve_isolation() {
    let env = TestEnv::new();
    let passphrase = "move-vault-passphrase";
    let (ok, _, err) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        passphrase,
        "--interactive-kdf",
    ]);
    assert!(ok, "vault setup failed: {err}");

    let storage = Storage::open(env.db_path()).expect("open db");
    storage
        .create_folder(
            FolderCreate {
                id: Some("fld-plain".to_string()),
                parent_id: None,
                name: "Inbox".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("plain folder");
    storage
        .create_folder(
            FolderCreate {
                id: Some("fld-vault".to_string()),
                parent_id: None,
                name: "Vault".to_string(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("vault folder");
    storage
        .create_folder(
            FolderCreate {
                id: Some("fld-vault-sub".to_string()),
                parent_id: Some(Some("fld-vault".to_string())),
                name: "VaultSub".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("vault subfolder");
    drop(storage);

    let (ok, cli_plain, err) = env.run_cli(&[
        "new",
        "CLI Plain Note",
        "--id",
        "cli-move-1",
        "--folder",
        "fld-plain",
        "--content",
        "CliMoveSecretPhrase33",
    ]);
    assert!(ok, "cli new failed: {err}");
    assert_eq!(cli_plain["encryption_mode"], "none");

    let sample_file = env.dir.path().join("unencrypted.txt");
    std::fs::write(&sample_file, b"plain upload").expect("write sample");
    let sample_str = sample_file.to_string_lossy().to_string();
    let (ok, _, _) = env.run_cli(&["push", &sample_str, "--folder", "fld-vault", "--local-only"]);
    assert!(!ok, "push into vault folder must be rejected");

    let (ok, _, _) = env.run_cli(&["edit", "cli-move-1", "--folder", "fld-vault"]);
    assert!(
        !ok,
        "cli edit moving plaintext into vault without passphrase must fail"
    );

    let (ok, cli_moved, err) = env.run_cli(&[
        "edit",
        "cli-move-1",
        "--folder",
        "fld-vault-sub",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli edit moving plaintext into vault failed: {err}");
    assert_eq!(cli_moved["encryption_mode"], "e2ee_v1");
    assert_eq!(cli_moved["title"], "CLI Plain Note");

    let storage = Storage::open(env.db_path()).expect("open db");
    let raw_cli = storage
        .get_item("cli-move-1")
        .expect("get cli")
        .expect("exists");
    assert_eq!(raw_cli.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw_cli.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert_eq!(raw_cli.ai_index_status, AiIndexStatus::Disabled);
    assert_eq!(
        storage.raw_fts_count_for_item("cli-move-1").expect("fts"),
        0
    );
    drop(storage);

    let (ok, _, _) = env.run_cli(&["edit", "cli-move-1", "--clear-folder"]);
    assert!(
        !ok,
        "cli edit moving E2EE item out of vault without passphrase must fail"
    );

    let (ok, cli_out, err) = env.run_cli(&[
        "edit",
        "cli-move-1",
        "--clear-folder",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli edit moving out of vault failed: {err}");
    assert_eq!(cli_out["encryption_mode"], "e2ee_v1");

    let (ok, _, err) = env.run_cli(&[
        "new",
        "MCP Plain Note",
        "--id",
        "mcp-move-1",
        "--folder",
        "fld-plain",
        "--content",
        "McpMoveSecretPhrase44",
    ]);
    assert!(ok, "create mcp-move-1 failed: {err}");

    let mut locked_mcp = McpSession::spawn(&env, &[], &[]);
    let _ = locked_mcp.request(1, "initialize", Some(json!({})));
    let (is_err, locked_move_res) = locked_mcp.call_tool(
        2,
        "update_item",
        json!({ "id": "mcp-move-1", "folder_id": "fld-vault" }),
    );
    assert!(
        is_err,
        "locked MCP must reject moving plaintext into vault: {locked_move_res}"
    );
    locked_mcp.close();

    let mut unlocked_mcp = McpSession::spawn(
        &env,
        &["--unlock-vault", "--vault-passphrase", passphrase],
        &[],
    );
    let _ = unlocked_mcp.request(1, "initialize", Some(json!({})));

    let (is_err, moved_res) = unlocked_mcp.call_tool(
        2,
        "update_item",
        json!({ "id": "mcp-move-1", "folder_id": "fld-vault" }),
    );
    assert!(!is_err, "unlocked MCP move into vault failed: {moved_res}");
    assert_eq!(moved_res["title"], "MCP Plain Note");

    let (is_err, search_res) = unlocked_mcp.call_tool(
        3,
        "search_items",
        json!({ "query": "McpMoveSecretPhrase44" }),
    );
    assert!(!is_err);
    assert_eq!(search_res["results"].as_array().map(Vec::len), Some(1));
    assert_eq!(search_res["results"][0]["from_vault"], true);

    let (is_err, restored_res) = unlocked_mcp.call_tool(
        4,
        "restore_revision",
        json!({ "id": "mcp-move-1", "revision": 1 }),
    );
    assert!(!is_err, "restore revision in vault failed: {restored_res}");
    assert_eq!(restored_res["title"], "MCP Plain Note");

    let (is_err, moved_out_res) = unlocked_mcp.call_tool(
        5,
        "update_item",
        json!({ "id": "mcp-move-1", "folder_id": null }),
    );
    assert!(!is_err, "move out failed: {moved_out_res}");
    unlocked_mcp.close();

    let verify_storage = Storage::open(env.db_path()).expect("reopen");
    let raw_mcp = verify_storage
        .get_item("mcp-move-1")
        .expect("get mcp")
        .expect("exists");
    assert_eq!(raw_mcp.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(raw_mcp.title, ENCRYPTED_TITLE_PLACEHOLDER);
    assert_eq!(
        verify_storage
            .raw_fts_count_for_item("mcp-move-1")
            .expect("fts"),
        0
    );
    assert!(
        verify_storage
            .search_fts(&LocalSearchQuery::new("McpMoveSecretPhrase44"))
            .expect("fts search")
            .results
            .is_empty()
    );
    for (item_id, secrets) in [
        ("cli-move-1", ["CLI Plain Note", "CliMoveSecretPhrase33"]),
        ("mcp-move-1", ["MCP Plain Note", "McpMoveSecretPhrase44"]),
    ] {
        let revs = verify_storage
            .list_item_revisions(item_id)
            .expect("revisions");
        assert!(!revs.is_empty());
        for rev in revs {
            assert_eq!(rev.encryption_mode, EncryptionMode::E2eeV1);
            assert_eq!(rev.title, ENCRYPTED_TITLE_PLACEHOLDER);
            let rev_raw = serde_json::to_string(&rev).expect("serialize rev");
            for secret in secrets {
                assert!(!rev_raw.contains(secret), "revision leaked {secret}");
            }
        }
        let pending_for_item: Vec<_> = verify_storage
            .peek_outbox(50, i64::MAX)
            .expect("outbox")
            .into_iter()
            .filter(|m| m.entity_id.as_deref() == Some(item_id))
            .collect();
        assert!(!pending_for_item.is_empty());
        assert_eq!(pending_for_item[0].base_revision, None);
        for entry in pending_for_item {
            let entry_raw = serde_json::to_string(&entry).expect("serialize entry");
            for secret in secrets {
                assert!(!entry_raw.contains(secret), "outbox leaked {secret}");
            }
        }
    }
}

#[test]
fn mcp_stdio_filters_link_neighbors_by_folder_scope() {
    let env = TestEnv::new();
    let storage = Storage::open(env.db_path()).expect("open db");
    storage
        .create_folder(
            FolderCreate {
                id: Some("scope-root".to_string()),
                parent_id: None,
                name: "ScopeRoot".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("scope root");
    storage
        .create_folder(
            FolderCreate {
                id: Some("scope-sub".to_string()),
                parent_id: Some(Some("scope-root".to_string())),
                name: "ScopeSub".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("scope sub");
    storage
        .create_folder(
            FolderCreate {
                id: Some("outside-folder".to_string()),
                parent_id: None,
                name: "Outside".to_string(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .expect("outside");
    drop(storage);

    let (ok, _, err) = env.run_cli(&[
        "new",
        "In Scope Sub",
        "--id",
        "item-in-sub",
        "--folder",
        "scope-sub",
        "--content",
        "Sub links to [[item-center]]",
    ]);
    assert!(ok, "create sub item failed: {err}");

    let (ok, _, err) = env.run_cli(&[
        "new",
        "Secret Outside",
        "--id",
        "item-out-1",
        "--folder",
        "outside-folder",
        "--content",
        "Outside secret snippet linking [[item-center]]",
    ]);
    assert!(ok, "create outside item failed: {err}");

    let (ok, _, err) = env.run_cli(&[
        "new",
        "Root Unscoped",
        "--id",
        "item-root-1",
        "--content",
        "Root secret snippet linking [[item-center]]",
    ]);
    assert!(ok, "create root item failed: {err}");

    let (ok, _, err) = env.run_cli(&[
        "new",
        "Center Scoped",
        "--id",
        "item-center",
        "--folder",
        "scope-root",
        "--content",
        "Links out to [[item-in-sub]] and [[item-out-1]] and [[item-root-1]]",
    ]);
    assert!(ok, "create center item failed: {err}");

    let (ok, _, err) = env.run_cli(&["edit", "item-in-sub", "--append", "\nPing [[item-center]]"]);
    assert!(ok, "refresh sub links failed: {err}");
    let (ok, _, err) = env.run_cli(&["edit", "item-out-1", "--append", "\nPing [[item-center]]"]);
    assert!(ok, "refresh out links failed: {err}");
    let (ok, _, err) = env.run_cli(&["edit", "item-root-1", "--append", "\nPing [[item-center]]"]);
    assert!(ok, "refresh root links failed: {err}");

    let mut mcp = McpSession::spawn(&env, &["--folder-scope", "scope-root"], &[]);
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, backlinks_res) = mcp.call_tool(2, "get_backlinks", json!({ "id": "item-center" }));
    assert!(!is_err, "get_backlinks failed: {backlinks_res}");
    let bl_ids: Vec<&str> = backlinks_res["backlinks"]
        .as_array()
        .expect("backlinks")
        .iter()
        .filter_map(|l| l["item"]["id"].as_str())
        .collect();
    let out_ids: Vec<&str> = backlinks_res["outgoing_links"]
        .as_array()
        .expect("outgoing")
        .iter()
        .filter_map(|l| l["item"]["id"].as_str())
        .collect();
    assert_eq!(bl_ids, vec!["item-in-sub"]);
    assert_eq!(out_ids, vec!["item-in-sub"]);

    let (is_err, detail_res) = mcp.call_tool(3, "get_item", json!({ "id": "item-center" }));
    assert!(!is_err, "get_item failed: {detail_res}");
    let detail_bl_ids: Vec<&str> = detail_res["backlinks"]
        .as_array()
        .expect("detail backlinks")
        .iter()
        .filter_map(|l| l["item"]["id"].as_str())
        .collect();
    let detail_out_ids: Vec<&str> = detail_res["outgoing_links"]
        .as_array()
        .expect("detail outgoing")
        .iter()
        .filter_map(|l| l["item"]["id"].as_str())
        .collect();
    assert_eq!(detail_bl_ids, vec!["item-in-sub"]);
    assert_eq!(detail_out_ids, vec!["item-in-sub"]);

    mcp.close();
}

#[test]
fn cli_export_paginates_all_pages_and_resolves_blob_content() {
    let env = TestEnv::new();
    let storage = Storage::open(env.db_path()).expect("open db");
    for i in 0..65 {
        storage
            .create_item(
                ItemCreate {
                    id: Some(format!("paged-{i:03}")),
                    kind: ItemKind::Markdown,
                    title: Some(format!("Note {i:03}")),
                    content_inline: Some(format!("Body for note {i:03}")),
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
                "cli",
                1000 + i as i64,
            )
            .expect("seed item");
    }
    drop(storage);

    let files_out = env.dir.path().join("export-files-65");
    let files_str = files_out.to_string_lossy().to_string();
    let (ok, res_files, err) = env.run_cli(&["export", &files_str, "--format", "files"]);
    assert!(ok, "export files 65 failed: {err}");
    assert_eq!(res_files["exported_count"], 65);
    assert_eq!(res_files["unavailable_count"], 0);
    assert_eq!(std::fs::read_dir(&files_out).expect("read_dir").count(), 65);

    let md_out = env.dir.path().join("export-md-65");
    let md_str = md_out.to_string_lossy().to_string();
    let (ok, res_md, err) = env.run_cli(&["export", &md_str, "--format", "markdown"]);
    assert!(ok, "export md 65 failed: {err}");
    assert_eq!(res_md["exported_count"], 65);
    assert_eq!(std::fs::read_dir(&md_out).expect("read_dir").count(), 65);

    let (ok, raw_json, err) = env.run_cli_raw(&["export", "-", "--format", "json"]);
    assert!(ok, "export json 65 failed: {err}");
    let bundle: Value = serde_json::from_str(&raw_json).expect("bundle");
    assert_eq!(bundle["count"], 65);
    assert_eq!(bundle["items"].as_array().map(Vec::len), Some(65));

    let (ok, ls_res, err) = env.run_cli(&["ls", "--limit", "100"]);
    assert!(ok, "ls 100 failed: {err}");
    assert_eq!(ls_res["total"], 65);
    assert_eq!(ls_res["items"].as_array().map(Vec::len), Some(65));

    let blob_env = TestEnv::new();
    let (url, _state, _handle) = spawn_mock_server();
    let (ok, _, err) = blob_env.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--token",
        "pat_blob_export",
    ]);
    assert!(ok, "login failed: {err}");

    let img_path = blob_env.dir.path().join("picture.png");
    let img_bytes = b"\x89PNG\r\n\x1a\nMOCK_IMAGE_BYTES";
    std::fs::write(&img_path, img_bytes).expect("write img");
    let img_str = img_path.to_string_lossy().to_string();
    let (ok, pushed_img, err) = blob_env.run_cli(&["push", &img_str, "--title", "Picture"]);
    assert!(ok, "push img failed: {err}");
    let img_id = pushed_img["id"].as_str().expect("img id").to_string();

    let big_text_path = blob_env.dir.path().join("huge.md");
    let big_text = format!("HEADER\n{}\nTAIL", "A".repeat(270 * 1024));
    std::fs::write(&big_text_path, big_text.as_bytes()).expect("write big md");
    let big_str = big_text_path.to_string_lossy().to_string();
    let (ok, pushed_big, err) = blob_env.run_cli(&["push", &big_str, "--title", "Huge Note"]);
    assert!(ok, "push big md failed: {err}");
    let big_id = pushed_big["id"].as_str().expect("big id").to_string();
    assert!(pushed_big["content_inline"].is_null());
    assert!(pushed_big["blob_sha256"].is_string());

    let cached_export = blob_env.dir.path().join("blob-export-cached");
    let cached_str = cached_export.to_string_lossy().to_string();
    let (ok, cached_res, err) = blob_env.run_cli(&["export", &cached_str, "--format", "files"]);
    assert!(ok, "blob export cached failed: {err}");
    assert_eq!(cached_res["exported_count"], 2);
    assert_eq!(cached_res["unavailable_count"], 0);
    let img_short: String = img_id.chars().take(8).collect();
    let big_short: String = big_id.chars().take(8).collect();
    let exported_img =
        std::fs::read(cached_export.join(format!("{img_short}-Picture.png"))).expect("read png");
    assert_eq!(exported_img, img_bytes);
    let exported_big =
        std::fs::read_to_string(cached_export.join(format!("{big_short}-Huge-Note.md")))
            .expect("read big md");
    assert_eq!(exported_big, big_text);

    let (ok, json_res, err) = blob_env.run_cli_raw(&["export", "-", "--format", "json"]);
    assert!(ok, "blob json export failed: {err}");
    let json_bundle: Value = serde_json::from_str(&json_res).expect("json bundle");
    let big_entry = json_bundle["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|v| v["id"] == big_id)
        .expect("big entry");
    assert_eq!(big_entry["content_inline"], big_text);

    std::fs::remove_dir_all(blob_env.blobs_dir()).expect("clear blobs dir");
    std::fs::create_dir_all(blob_env.blobs_dir()).expect("recreate blobs dir");

    let remote_export = blob_env.dir.path().join("blob-export-remote");
    let remote_str = remote_export.to_string_lossy().to_string();
    let (ok, remote_res, err) = blob_env.run_cli(&["export", &remote_str, "--format", "files"]);
    assert!(ok, "blob export remote failed: {err}");
    assert_eq!(remote_res["exported_count"], 2);
    assert_eq!(remote_res["unavailable_count"], 0);
    assert_eq!(
        std::fs::read(remote_export.join(format!("{img_short}-Picture.png"))).expect("read png"),
        img_bytes
    );

    std::fs::remove_dir_all(blob_env.blobs_dir()).expect("clear blobs dir 2");
    std::fs::create_dir_all(blob_env.blobs_dir()).expect("recreate blobs dir 2");
    std::fs::remove_file(blob_env.dir.path().join("config").join("config.json"))
        .expect("remove config");

    let missing_export = blob_env.dir.path().join("blob-export-missing");
    let missing_str = missing_export.to_string_lossy().to_string();
    let (ok, missing_res, err) = blob_env.run_cli(&["export", &missing_str, "--format", "files"]);
    assert!(ok, "blob export missing failed: {err}");
    assert_eq!(missing_res["exported_count"], 0);
    assert_eq!(missing_res["unavailable_count"], 2);
    assert_eq!(missing_res["unavailable"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        std::fs::read_dir(&missing_export)
            .expect("read_dir")
            .count(),
        0
    );
}

#[test]
fn cli_and_mcp_decrypt_encrypted_conflict_copies() {
    let env = TestEnv::new();
    let passphrase = "cli-conflict-pass";
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault setup");
    let enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "orig-cli-item-1",
        "CLI Conflict Title",
        Some("CliConflictSecretPhrase77"),
    )
    .expect("encrypt");
    let mut conflict_meta = enc.encryption_meta.clone();
    conflict_meta.source_item_id = Some("orig-cli-item-1".to_string());

    let storage = Storage::open(env.db_path()).expect("open db");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");
    storage
        .create_item(
            ItemCreate {
                id: Some("orig-cli-item-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc.encryption_meta).expect("meta")),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            90,
        )
        .expect("create orig item");
    storage
        .delete_item("orig-cli-item-1", false, "sync", 95)
        .expect("soft delete orig item");
    storage
        .create_item(
            ItemCreate {
                id: Some("cli-conflict-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc.content_inline,
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_meta).expect("meta")),
                ai_index_status: None,
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            100,
        )
        .expect("create conflict item");
    drop(storage);

    let (ok, get_res, err) = env.run_cli(&[
        "get",
        "cli-conflict-1",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli get conflict copy failed: {err}");
    assert_eq!(get_res["title"], "CLI Conflict Title");
    assert_eq!(get_res["content_inline"], "CliConflictSecretPhrase77");

    let (ok, export_raw, err) = env.run_cli_raw(&[
        "export",
        "-",
        "--format",
        "json",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli export conflict copy failed: {err}");
    let export_bundle: Value = serde_json::from_str(&export_raw).expect("export bundle");
    let exported = export_bundle["items"].as_array().expect("items");
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0]["title"], "CLI Conflict Title");
    assert_eq!(exported[0]["content_inline"], "CliConflictSecretPhrase77");

    let mut mcp = McpSession::spawn(
        &env,
        &["--unlock-vault", "--vault-passphrase", passphrase],
        &[],
    );
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, mcp_get) = mcp.call_tool(2, "get_item", json!({ "id": "cli-conflict-1" }));
    assert!(!is_err, "mcp get_item conflict copy failed: {mcp_get}");
    assert_eq!(mcp_get["title"], "CLI Conflict Title");
    assert_eq!(mcp_get["content_inline"], "CliConflictSecretPhrase77");

    let (is_err, mcp_list) = mcp.call_tool(3, "list_items", json!({}));
    assert!(!is_err, "mcp list_items conflict copy failed: {mcp_list}");
    assert_eq!(mcp_list["items"][0]["title"], "CLI Conflict Title");

    let (is_err, mcp_search) = mcp.call_tool(
        4,
        "search_items",
        json!({ "query": "CliConflictSecretPhrase77" }),
    );
    assert!(!is_err, "mcp search conflict copy failed: {mcp_search}");
    assert_eq!(mcp_search["results"][0]["item_id"], "cli-conflict-1");

    mcp.close();

    let (ok, edited, err) = env.run_cli(&[
        "edit",
        "cli-conflict-1",
        "--append",
        "\nAppendedLine",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli edit conflict copy failed: {err}");
    assert_eq!(edited["title"], "CLI Conflict Title");
    assert_eq!(
        edited["content_inline"],
        "CliConflictSecretPhrase77\nAppendedLine"
    );
}

#[test]
fn mcp_stdio_and_cli_reject_cross_folder_and_unauthenticated_conflict_aliases() {
    let env = TestEnv::new();
    let passphrase = "mcp-scope-conflict-pass";
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault setup");

    let storage = Storage::open(env.db_path()).expect("open db");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");
    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-a".to_string()),
                parent_id: None,
                name: "Folder A".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("folder a");
    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-a-sub".to_string()),
                parent_id: Some(Some("folder-a".to_string())),
                name: "Folder A Sub".to_string(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("folder a sub");
    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-b".to_string()),
                parent_id: None,
                name: "Folder B".to_string(),
                icon: None,
                sort_order: Some(2),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("folder b");

    let enc_b = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "item-b-secret",
        "SecretTitleFromB",
        Some("ExfilTargetToken991"),
    )
    .expect("encrypt b");
    storage
        .create_item(
            ItemCreate {
                id: Some("item-b-secret".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_b.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-b".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&enc_b.encryption_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            100,
        )
        .expect("create b");

    let enc_a_orig = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "item-a-orig",
        "ScopedTitleA",
        Some("LegitOrigToken112"),
    )
    .expect("encrypt a orig");
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-orig".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_a_orig.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&enc_a_orig.encryption_meta).expect("meta"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            101,
        )
        .expect("create a orig");

    let enc_a_conflict = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "item-a-orig",
        "LegitConflictTitle",
        Some("LegitConflictToken334"),
    )
    .expect("encrypt a conflict");
    let mut a_conflict_meta = enc_a_conflict.encryption_meta.clone();
    a_conflict_meta.source_item_id = Some("item-a-orig".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-conflict".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_a_conflict.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": "item-a-orig" })),
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&a_conflict_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            102,
        )
        .expect("create a conflict");

    let mut spoof_meta = enc_b.encryption_meta.clone();
    spoof_meta.source_item_id = Some("item-b-secret".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-spoof".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_b.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": "item-b-secret" })),
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&spoof_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            103,
        )
        .expect("create spoof");

    let missing_enc = encrypt_inline_item(
        &bundle.vmk,
        "vk_1",
        "deleted-or-unpulled-b",
        "MissingSrcTitle",
        Some("MissingSrcToken556"),
    )
    .expect("encrypt missing");
    let mut missing_meta = missing_enc.encryption_meta.clone();
    missing_meta.source_item_id = Some("deleted-or-unpulled-b".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-a-missing".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: missing_enc.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&missing_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            104,
        )
        .expect("create missing src spoof");

    let mut sub_spoof_meta = enc_a_orig.encryption_meta.clone();
    sub_spoof_meta.source_item_id = Some("item-a-orig".to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("item-sub-spoof".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: enc_a_orig.content_inline.clone(),
                blob_sha256: None,
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-a-sub".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&sub_spoof_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            105,
        )
        .expect("create sub spoof");
    drop(storage);

    let mut mcp = McpSession::spawn(
        &env,
        &[
            "--unlock-vault",
            "--vault-passphrase",
            passphrase,
            "--folder-scope",
            "folder-a",
        ],
        &[],
    );
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, search_exfil) =
        mcp.call_tool(2, "search_items", json!({ "query": "ExfilTargetToken991" }));
    assert!(!is_err, "search failed: {search_exfil}");
    assert_eq!(search_exfil["total"], 0);

    let (is_err, search_title) =
        mcp.call_tool(3, "search_items", json!({ "query": "SecretTitleFromB" }));
    assert!(!is_err, "search title failed: {search_title}");
    assert_eq!(search_title["total"], 0);

    let (is_err, search_missing) =
        mcp.call_tool(4, "search_items", json!({ "query": "MissingSrcToken556" }));
    assert!(!is_err, "search missing failed: {search_missing}");
    assert_eq!(search_missing["total"], 0);

    let (is_err, search_legit) = mcp.call_tool(
        5,
        "search_items",
        json!({ "query": "LegitConflictToken334" }),
    );
    assert!(!is_err, "search legit failed: {search_legit}");
    assert_eq!(search_legit["total"], 1);
    assert_eq!(search_legit["results"][0]["item_id"], "item-a-conflict");

    let (is_err, legit_get) = mcp.call_tool(6, "get_item", json!({ "id": "item-a-conflict" }));
    assert!(!is_err, "get legit conflict failed: {legit_get}");
    assert_eq!(legit_get["title"], "LegitConflictTitle");
    assert_eq!(legit_get["content_inline"], "LegitConflictToken334");

    let (is_err, spoof_get) = mcp.call_tool(7, "get_item", json!({ "id": "item-a-spoof" }));
    assert!(is_err, "cross-folder spoof must be rejected: {spoof_get}");

    let (is_err, missing_get) = mcp.call_tool(8, "get_item", json!({ "id": "item-a-missing" }));
    assert!(
        is_err,
        "missing-source spoof must be rejected: {missing_get}"
    );

    let (is_err, spoof_slice) = mcp.call_tool(
        9,
        "read_item_slice",
        json!({ "id": "item-a-spoof", "mode": "lines", "start_line": 1, "end_line": 1 }),
    );
    assert!(
        is_err,
        "read_item_slice must reject cross-folder spoof: {spoof_slice}"
    );

    let (is_err, spoof_update) = mcp.call_tool(
        10,
        "update_item",
        json!({ "id": "item-a-spoof", "mode": "append", "content": "\nhack" }),
    );
    assert!(
        is_err,
        "update_item must reject cross-folder spoof: {spoof_update}"
    );

    let (is_err, listed) = mcp.call_tool(11, "list_items", json!({}));
    assert!(!is_err, "list_items failed: {listed}");
    let listed_raw = serde_json::to_string(&listed).expect("json");
    assert!(!listed_raw.contains("SecretTitleFromB"));
    assert!(!listed_raw.contains("MissingSrcTitle"));
    assert!(listed_raw.contains("LegitConflictTitle"));

    let res_spoof = mcp.request(
        12,
        "resources/read",
        Some(json!({ "uri": "typica://items/item-a-spoof" })),
    );
    assert!(
        res_spoof.get("error").is_some(),
        "resource read must reject spoofed item: {res_spoof}"
    );

    let res_folder = mcp.request(
        13,
        "resources/read",
        Some(json!({ "uri": "typica://folders/folder-a" })),
    );
    let res_folder_text = res_folder["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(!res_folder_text.contains("SecretTitleFromB"));
    assert!(res_folder_text.contains("LegitConflictTitle"));

    let res_recent = mcp.request(
        14,
        "resources/read",
        Some(json!({ "uri": "typica://recent" })),
    );
    let res_recent_text = res_recent["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(!res_recent_text.contains("SecretTitleFromB"));
    assert!(res_recent_text.contains("LegitConflictTitle"));

    mcp.close();

    let mut mcp_sub = McpSession::spawn(
        &env,
        &[
            "--unlock-vault",
            "--vault-passphrase",
            passphrase,
            "--folder-scope",
            "folder-a-sub",
        ],
        &[],
    );
    let _ = mcp_sub.request(1, "initialize", Some(json!({})));
    let (is_err, sub_spoof_get) =
        mcp_sub.call_tool(2, "get_item", json!({ "id": "item-sub-spoof" }));
    assert!(
        is_err,
        "parent-folder alias into child scope must be rejected: {sub_spoof_get}"
    );
    let (is_err, sub_search) =
        mcp_sub.call_tool(3, "search_items", json!({ "query": "LegitOrigToken112" }));
    assert!(!is_err);
    assert_eq!(sub_search["total"], 0);
    mcp_sub.close();

    let (ok, _, _) = env.run_cli(&[
        "get",
        "item-a-spoof",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(!ok, "cli get must reject cross-folder spoof");

    let (ok, _, _) = env.run_cli(&[
        "edit",
        "item-a-spoof",
        "--append",
        "\nappend",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(!ok, "cli edit must reject cross-folder spoof");

    let (ok, search_cli_a, err) = env.run_cli(&[
        "search",
        "ExfilTargetToken991",
        "--folder",
        "folder-a",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli search failed: {err}");
    assert_eq!(search_cli_a["total"], 0);

    let (ok, export_raw, _) = env.run_cli_raw(&[
        "export",
        "-",
        "--format",
        "json",
        "--folder",
        "folder-a",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(!ok, "cli export must reject cross-folder spoof");
    assert!(!export_raw.contains("ExfilTargetToken991"));
    assert!(!export_raw.contains("SecretTitleFromB"));
}

#[test]
fn cli_export_and_get_decrypt_unlocked_e2ee_conflict_copy_blobs() {
    let env = TestEnv::new();
    let passphrase = "cli-conflict-blob-pass";
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault setup");

    let storage = Storage::open(env.db_path()).expect("open db");
    let cache = BlobCache::new(env.blobs_dir(), 8 * 1024 * 1024).expect("blob cache");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");
    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-a".to_string()),
                parent_id: None,
                name: "Vault A".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("folder a");
    storage
        .create_folder(
            FolderCreate {
                id: Some("folder-b".to_string()),
                parent_id: None,
                name: "Vault B".to_string(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("folder b");

    let orig_bin_id = "orig-cli-bin-1";
    let orig_bin_enc = encrypt_inline_item(&bundle.vmk, "vk_1", orig_bin_id, "Orig CLI Bin", None)
        .expect("encrypt orig bin");
    let orig_bin_dek = unwrap_dek(
        &bundle.vmk,
        &orig_bin_enc.encryption_meta.wrapped_dek,
        orig_bin_id,
    )
    .expect("unwrap orig bin dek");
    let orig_bin_blob =
        encrypt_item_blob(&orig_bin_dek, orig_bin_id, b"orig-cli-bin-body").expect("enc orig bin");
    let orig_bin_sha = hex::encode(Sha256::digest(&orig_bin_blob));
    cache
        .put(&storage, Some(&orig_bin_sha), &orig_bin_blob, false, 100)
        .expect("cache orig bin");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: orig_bin_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&orig_bin_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: orig_bin_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 100,
        })
        .expect("upsert orig bin meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(orig_bin_id.to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(orig_bin_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&orig_bin_enc.encryption_meta).expect("meta"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            100,
        )
        .expect("create orig bin");
    storage
        .delete_item(orig_bin_id, false, "sync", 101)
        .expect("soft delete orig bin");

    let conflict_bin_plain = b"\x00\x02CliConflictBinaryBlob88\xfe".to_vec();
    let conflict_bin_enc =
        encrypt_inline_item(&bundle.vmk, "vk_1", orig_bin_id, "Conflict CLI Bin", None)
            .expect("encrypt conflict bin");
    let conflict_bin_dek = unwrap_dek(
        &bundle.vmk,
        &conflict_bin_enc.encryption_meta.wrapped_dek,
        orig_bin_id,
    )
    .expect("unwrap conflict bin dek");
    let conflict_bin_blob = encrypt_item_blob(&conflict_bin_dek, orig_bin_id, &conflict_bin_plain)
        .expect("enc conflict bin");
    let conflict_bin_sha = hex::encode(Sha256::digest(&conflict_bin_blob));
    cache
        .put(
            &storage,
            Some(&conflict_bin_sha),
            &conflict_bin_blob,
            false,
            102,
        )
        .expect("cache conflict bin");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: conflict_bin_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&conflict_bin_sha).expect("r2 key"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: conflict_bin_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 102,
        })
        .expect("upsert conflict bin meta");
    let mut conflict_bin_meta = conflict_bin_enc.encryption_meta;
    conflict_bin_meta.source_item_id = Some(orig_bin_id.to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("cli-conflict-bin-1".to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_bin_sha.clone()),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: Some(json!({ "conflict_of": orig_bin_id })),
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_bin_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            102,
        )
        .expect("create conflict bin");

    let orig_md_id = "orig-cli-md-1";
    let orig_md_enc = encrypt_inline_item(&bundle.vmk, "vk_1", orig_md_id, "Orig CLI Md", None)
        .expect("encrypt orig md");
    let orig_md_dek = unwrap_dek(
        &bundle.vmk,
        &orig_md_enc.encryption_meta.wrapped_dek,
        orig_md_id,
    )
    .expect("unwrap orig md dek");
    let orig_md_blob =
        encrypt_item_blob(&orig_md_dek, orig_md_id, b"orig-md-body").expect("enc orig md");
    let orig_md_sha = hex::encode(Sha256::digest(&orig_md_blob));
    cache
        .put(&storage, Some(&orig_md_sha), &orig_md_blob, false, 103)
        .expect("cache orig md");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: orig_md_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&orig_md_sha).expect("r2 key"),
            mime_type: "text/markdown".to_string(),
            byte_size: orig_md_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 103,
        })
        .expect("upsert orig md meta");
    storage
        .create_item(
            ItemCreate {
                id: Some(orig_md_id.to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(orig_md_sha),
                mime_type: Some("text/markdown".to_string()),
                metadata: None,
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(
                    serde_json::to_value(&orig_md_enc.encryption_meta).expect("meta"),
                ),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            103,
        )
        .expect("create orig md");

    let conflict_md_plain = b"ConflictCliMarkdownBlobBody99\nSecondLine";
    let conflict_md_enc =
        encrypt_inline_item(&bundle.vmk, "vk_1", orig_md_id, "Conflict CLI Md", None)
            .expect("encrypt conflict md");
    let conflict_md_dek = unwrap_dek(
        &bundle.vmk,
        &conflict_md_enc.encryption_meta.wrapped_dek,
        orig_md_id,
    )
    .expect("unwrap conflict md dek");
    let conflict_md_blob = encrypt_item_blob(&conflict_md_dek, orig_md_id, conflict_md_plain)
        .expect("enc conflict md");
    let conflict_md_sha = hex::encode(Sha256::digest(&conflict_md_blob));
    cache
        .put(
            &storage,
            Some(&conflict_md_sha),
            &conflict_md_blob,
            false,
            104,
        )
        .expect("cache conflict md");
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: conflict_md_sha.clone(),
            r2_key: BlobMeta::r2_key_for_sha256(&conflict_md_sha).expect("r2 key"),
            mime_type: "text/markdown".to_string(),
            byte_size: conflict_md_blob.len() as u64,
            is_encrypted: true,
            thumb_r2_key: None,
            created_at: 104,
        })
        .expect("upsert conflict md meta");
    let mut conflict_md_meta = conflict_md_enc.encryption_meta;
    conflict_md_meta.source_item_id = Some(orig_md_id.to_string());
    storage
        .create_item(
            ItemCreate {
                id: Some("cli-conflict-md-1".to_string()),
                kind: ItemKind::Markdown,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_md_sha),
                mime_type: Some("text/markdown".to_string()),
                metadata: Some(json!({ "conflict_of": orig_md_id })),
                extracted_text: None,
                folder_id: Some("folder-a".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_md_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            104,
        )
        .expect("create conflict md");

    storage
        .create_item(
            ItemCreate {
                id: Some("cli-spoof-bin-1".to_string()),
                kind: ItemKind::File,
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: None,
                blob_sha256: Some(conflict_bin_sha),
                mime_type: Some("application/octet-stream".to_string()),
                metadata: Some(json!({ "conflict_of": orig_bin_id })),
                extracted_text: None,
                folder_id: Some("folder-b".to_string()),
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&conflict_bin_meta).expect("meta")),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "sync",
            105,
        )
        .expect("create spoof bin");
    drop(storage);

    let files_dir = env.dir.path().join("conflict-export-files");
    let files_str = files_dir.to_string_lossy().to_string();
    let (ok, files_res, err) = env.run_cli(&[
        "export",
        &files_str,
        "--format",
        "files",
        "--folder",
        "folder-a",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli export files failed: {err}");
    assert_eq!(
        files_res["unavailable_count"], 0,
        "unavailable: {files_res}"
    );
    assert_eq!(files_res["exported_count"], 3);
    assert_eq!(
        std::fs::read(files_dir.join("cli-conf-Conflict-CLI-Bin.bin")).expect("read bin"),
        conflict_bin_plain
    );
    assert_eq!(
        std::fs::read(files_dir.join("cli-conf-Conflict-CLI-Md.md")).expect("read md"),
        conflict_md_plain
    );

    let md_dir = env.dir.path().join("conflict-export-md");
    let md_str = md_dir.to_string_lossy().to_string();
    let (ok, md_res, err) = env.run_cli(&[
        "export",
        &md_str,
        "--format",
        "markdown",
        "--folder",
        "folder-a",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli export markdown failed: {err}");
    assert_eq!(md_res["unavailable_count"], 0, "unavailable: {md_res}");
    assert_eq!(
        std::fs::read(md_dir.join("cli-conf-Conflict-CLI-Md.md")).expect("read md export"),
        conflict_md_plain
    );

    let (ok, json_raw, err) = env.run_cli_raw(&[
        "export",
        "-",
        "--format",
        "json",
        "--folder",
        "folder-a",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli export json failed: {err}");
    let json_bundle: Value = serde_json::from_str(&json_raw).expect("json bundle");
    assert_eq!(json_bundle["unavailable_count"], 0, "bundle: {json_bundle}");
    let conflict_md_json = json_bundle["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|v| v["id"] == "cli-conflict-md-1")
        .expect("conflict md item");
    assert_eq!(conflict_md_json["title"], "Conflict CLI Md");
    assert_eq!(
        conflict_md_json["content_inline"],
        "ConflictCliMarkdownBlobBody99\nSecondLine"
    );

    let out_bin = env.dir.path().join("cli-get-conflict-bin.bin");
    let out_bin_str = out_bin.to_string_lossy().to_string();
    let (ok, get_bin_res, err) = env.run_cli(&[
        "get",
        "cli-conflict-bin-1",
        "--output",
        &out_bin_str,
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli get --output failed: {err}");
    assert_eq!(get_bin_res["title"], "Conflict CLI Bin");
    assert_eq!(
        std::fs::read(&out_bin).expect("read out"),
        conflict_bin_plain
    );

    let (ok, get_slice_res, err) = env.run_cli(&[
        "get",
        "cli-conflict-md-1",
        "--lines",
        "1-1",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(ok, "cli get --lines failed: {err}");
    assert_eq!(get_slice_res["content"], "ConflictCliMarkdownBlobBody99");

    let (ok, _, _) = env.run_cli(&[
        "get",
        "cli-spoof-bin-1",
        "--output",
        &out_bin_str,
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(!ok, "cli get must reject cross-folder spoofed blob");

    let spoof_dir = env.dir.path().join("conflict-export-spoof");
    let spoof_str = spoof_dir.to_string_lossy().to_string();
    let (ok, _, _) = env.run_cli(&[
        "export",
        &spoof_str,
        "--format",
        "files",
        "--folder",
        "folder-b",
        "--unlock-vault",
        "--vault-passphrase",
        passphrase,
    ]);
    assert!(!ok, "cli export must reject cross-folder spoofed blob");
}

#[test]
fn mcp_stdio_vault_create_item_rejects_plaintext_blob() {
    let env = TestEnv::new();
    let passphrase = "vault-blob-reject-pass";
    let storage = Storage::open(env.db_path()).expect("open db");
    let bundle =
        setup_vault_credentials(passphrase, KdfParams::interactive()).expect("vault setup");
    storage
        .set_sync_state("vault_kdf_salt", &bundle.vault_kdf_salt, 100)
        .expect("salt");
    storage
        .set_sync_state("vault_key_check", &bundle.vault_key_check, 100)
        .expect("check");
    storage
        .create_folder(
            FolderCreate {
                id: Some("vault-blob-folder".to_string()),
                parent_id: None,
                name: "Private Vault".to_string(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .expect("vault folder");

    let blob_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    storage
        .upsert_blob_meta(&BlobMeta {
            sha256: blob_sha.to_string(),
            r2_key: format!("blobs/{blob_sha}"),
            mime_type: "application/octet-stream".to_string(),
            byte_size: 42,
            is_encrypted: false,
            thumb_r2_key: None,
            created_at: 100,
        })
        .expect("upsert blob");
    drop(storage);

    let mut mcp = McpSession::spawn(
        &env,
        &["--unlock-vault", "--vault-passphrase", passphrase],
        &[],
    );
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, res) = mcp.call_tool(
        2,
        "create_item",
        json!({
            "kind": "file",
            "title": "Plaintext Blob In Vault",
            "folder_id": "vault-blob-folder",
            "blob_sha256": blob_sha
        }),
    );
    assert!(
        is_err,
        "unlocked vault create_item must reject plaintext blob_sha256: {res}"
    );
    mcp.close();
}

#[test]
fn mcp_stdio_read_item_slice_bounds_default_lines_max_lines_and_chars() {
    let env = TestEnv::new();
    let storage = Storage::open(env.db_path()).expect("open db");

    let lines_65: String = (1..=65)
        .map(|i| format!("line-{i:03}"))
        .collect::<Vec<_>>()
        .join("\n");
    storage
        .create_item(
            ItemCreate {
                id: Some("item-lines-65".to_string()),
                kind: ItemKind::Markdown,
                title: Some("Sixty Five Lines".to_string()),
                content_inline: Some(lines_65),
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
            100,
        )
        .expect("65-line item");

    let lines_550: String = (1..=550)
        .map(|i| format!("row-{i:03}"))
        .collect::<Vec<_>>()
        .join("\n");
    storage
        .create_item(
            ItemCreate {
                id: Some("item-lines-550".to_string()),
                kind: ItemKind::Plaintext,
                title: Some("Five Fifty Lines".to_string()),
                content_inline: Some(lines_550),
                blob_sha256: None,
                mime_type: Some("text/plain".to_string()),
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
            100,
        )
        .expect("550-line item");

    let long_line_1 = "x".repeat(10_000);
    let long_line_2 = "y".repeat(10_000);
    storage
        .create_item(
            ItemCreate {
                id: Some("item-long-lines".to_string()),
                kind: ItemKind::Plaintext,
                title: Some("Long Lines".to_string()),
                content_inline: Some(format!("{long_line_1}\n{long_line_2}")),
                blob_sha256: None,
                mime_type: Some("text/plain".to_string()),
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
            100,
        )
        .expect("long-lines item");
    drop(storage);

    let mut mcp = McpSession::spawn(&env, &[], &[]);
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, default_slice) =
        mcp.call_tool(2, "read_item_slice", json!({ "id": "item-lines-65" }));
    assert!(!is_err, "default slice failed: {default_slice}");
    assert_eq!(default_slice["total_lines"], 65);
    assert_eq!(default_slice["start_line"], 1);
    assert_eq!(default_slice["end_line"], 50);
    assert_eq!(default_slice["lines"].as_array().map(Vec::len), Some(50));
    assert_eq!(default_slice["truncated"], true);
    assert_eq!(default_slice["next_line"], 51);

    let (is_err, tail_slice) = mcp.call_tool(
        3,
        "read_item_slice",
        json!({ "id": "item-lines-65", "start_line": 51 }),
    );
    assert!(!is_err, "tail slice failed: {tail_slice}");
    assert_eq!(tail_slice["start_line"], 51);
    assert_eq!(tail_slice["end_line"], 65);
    assert_eq!(tail_slice["lines"].as_array().map(Vec::len), Some(15));
    assert_eq!(tail_slice["truncated"], false);
    assert!(tail_slice["next_line"].is_null());

    let (is_err, capped_slice) = mcp.call_tool(
        4,
        "read_item_slice",
        json!({ "id": "item-lines-550", "mode": "lines", "max_lines": 1000 }),
    );
    assert!(!is_err, "max_lines cap failed: {capped_slice}");
    assert_eq!(capped_slice["end_line"], 500);
    assert_eq!(capped_slice["lines"].as_array().map(Vec::len), Some(500));
    assert_eq!(capped_slice["truncated"], true);
    assert_eq!(capped_slice["next_line"], 501);

    let (is_err, char_capped_slice) = mcp.call_tool(
        5,
        "read_item_slice",
        json!({ "id": "item-long-lines", "mode": "lines" }),
    );
    assert!(!is_err, "char cap failed: {char_capped_slice}");
    assert_eq!(char_capped_slice["end_line"], 1);
    assert_eq!(char_capped_slice["lines"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        char_capped_slice["text"].as_str().map(str::len),
        Some(10_000)
    );
    assert_eq!(char_capped_slice["truncated"], true);
    assert_eq!(char_capped_slice["next_line"], 2);

    mcp.close();
}

#[test]
fn mcp_stdio_search_date_range_preserves_fractional_seconds() {
    let env = TestEnv::new();
    let storage = Storage::open(env.db_path()).expect("open db");
    let base_ms = 1_767_225_600_000_i64;

    for (id, offset_ms) in [
        ("item-ms-000", 0_i64),
        ("item-ms-500", 500_i64),
        ("item-ms-999", 999_i64),
    ] {
        storage
            .create_item(
                ItemCreate {
                    id: Some(id.to_string()),
                    kind: ItemKind::Markdown,
                    title: Some(format!("Subsecond {id}")),
                    content_inline: Some("SubSecondFilterProbeToken".to_string()),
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
                base_ms + offset_ms,
            )
            .expect("subsecond item");
    }
    drop(storage);

    let mut mcp = McpSession::spawn(&env, &[], &[]);
    let _ = mcp.request(1, "initialize", Some(json!({})));

    let (is_err, exact_000) = mcp.call_tool(
        2,
        "search_items",
        json!({
            "query": "SubSecondFilterProbeToken",
            "date_range": {
                "field": "updated_at",
                "from": "2026-01-01T00:00:00.000Z",
                "to": "2026-01-01T00:00:00.000Z"
            }
        }),
    );
    assert!(!is_err, "search .000Z failed: {exact_000}");
    assert_eq!(exact_000["total"], 1);
    assert_eq!(exact_000["results"][0]["item_id"], "item-ms-000");

    let (is_err, exact_999) = mcp.call_tool(
        3,
        "search_items",
        json!({
            "query": "SubSecondFilterProbeToken",
            "date_range": {
                "field": "updated_at",
                "from": "2026-01-01T00:00:00.999Z",
                "to": "2026-01-01T00:00:00.999Z"
            }
        }),
    );
    assert!(!is_err, "search .999Z failed: {exact_999}");
    assert_eq!(exact_999["total"], 1);
    assert_eq!(exact_999["results"][0]["item_id"], "item-ms-999");

    let (is_err, upper_half) = mcp.call_tool(
        4,
        "search_items",
        json!({
            "query": "SubSecondFilterProbeToken",
            "date_range": {
                "field": "updated_at",
                "from": "2026-01-01T00:00:00.5Z",
                "to": "2026-01-01T00:00:00.999Z"
            }
        }),
    );
    assert!(!is_err, "search .5Z..999Z failed: {upper_half}");
    assert_eq!(upper_half["total"], 2);
    let ids: Vec<&str> = upper_half["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter_map(|r| r["item_id"].as_str())
        .collect();
    assert!(ids.contains(&"item-ms-500"));
    assert!(ids.contains(&"item-ms-999"));
    assert!(!ids.contains(&"item-ms-000"));

    mcp.close();
}

#[test]
fn cli_vault_recovery_verify_export_import_and_rotate_local() {
    let env = TestEnv::new();
    let other_env = TestEnv::new();

    let (ok, setup_json, err) = env.run_cli(&["auth", "vault-setup", "--passphrase", "PassOne!23"]);
    assert!(ok, "vault-setup failed: {err}");
    assert_eq!(setup_json["configured"], true);
    assert!(setup_json["wrapped_vmk_by_recovery"].is_string());
    let old_salt = setup_json["vault_kdf_salt"].as_str().unwrap().to_string();
    let old_mnemonic = setup_json["recovery_key_mnemonic"]
        .as_str()
        .unwrap()
        .to_string();
    let old_base32 = setup_json["recovery_key_base32"]
        .as_str()
        .unwrap()
        .to_string();

    let (ok, status_json, err) = env.run_cli(&["auth", "status"]);
    assert!(ok, "status failed: {err}");
    assert_eq!(status_json["vault_configured"], true);
    assert_eq!(status_json["vault_recovery_available"], true);

    let (ok, other_setup, err) =
        other_env.run_cli(&["auth", "vault-setup", "--passphrase", "OtherPass!99"]);
    assert!(ok, "other vault-setup failed: {err}");
    let wrong_mnemonic = other_setup["recovery_key_mnemonic"]
        .as_str()
        .unwrap()
        .to_string();

    let (ok, item_json, err) = env.run_cli(&[
        "new",
        "Secret Alpha",
        "--encrypt",
        "--vault-passphrase",
        "PassOne!23",
        "-c",
        "secret-initial-body",
    ]);
    assert!(ok, "new --encrypt failed: {err}");
    let item_id = item_json["id"].as_str().unwrap().to_string();

    let (ok, v_mnem, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &old_mnemonic,
    ]);
    assert!(ok, "verify mnemonic failed: {err}");
    assert_eq!(v_mnem["valid"], true);
    assert_eq!(v_mnem["format"], "mnemonic");

    let (ok, v_b32, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &old_base32,
    ]);
    assert!(ok, "verify base32 failed: {err}");
    assert_eq!(v_b32["valid"], true);
    assert_eq!(v_b32["format"], "base32");

    let key_file = env.dir.path().join("rec.key");
    std::fs::write(&key_file, format!("{old_mnemonic}\n")).unwrap();
    let key_file_str = key_file.to_str().unwrap();
    let (ok, v_file, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key-file",
        key_file_str,
    ]);
    assert!(ok, "verify file failed: {err}");
    assert_eq!(v_file["valid"], true);

    let (ok, v_wrong, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &wrong_mnemonic,
    ]);
    assert!(ok, "verify wrong key should exit 0 with valid=false: {err}");
    assert_eq!(v_wrong["valid"], false);

    let (ok_bad, _, _) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        "malformed-syntax",
    ]);
    assert!(!ok_bad);

    let (ok, get_rec, err) = env.run_cli(&[
        "get",
        &item_id,
        "--unlock-vault",
        "--recovery-key",
        &old_base32,
    ]);
    assert!(ok, "get with recovery key failed: {err}");
    assert_eq!(get_rec["title"], "Secret Alpha");
    assert_eq!(get_rec["content_inline"], "secret-initial-body");

    let (ok, edit_rec, err) = env.run_cli(&[
        "edit",
        &item_id,
        "--append",
        "\nappended-via-recovery",
        "--recovery-key",
        &old_mnemonic,
    ]);
    assert!(ok, "edit with recovery key failed: {err}");
    assert_eq!(edit_rec["revision"], 2);

    let export_path = env.dir.path().join("recovery-bundle.json");
    let export_path_str = export_path.to_str().unwrap();
    let (ok, exp_json, err) =
        env.run_cli(&["auth", "vault-recovery-export", "--out", export_path_str]);
    assert!(ok, "export failed: {err}");
    assert_eq!(exp_json["exported"], true);
    assert_eq!(exp_json["version"], "e2ee_v1");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&export_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    let (ok, rot_json, err) = env.run_cli(&[
        "auth",
        "vault-rotate",
        "--recovery-key",
        &old_mnemonic,
        "--new-passphrase",
        "PassTwo!45",
    ]);
    assert!(ok, "vault-rotate failed: {err}");
    assert_eq!(rot_json["rotated"], true);
    assert_eq!(rot_json["rekeyed_items"], 1);
    let new_salt = rot_json["vault_kdf_salt"].as_str().unwrap().to_string();
    let new_mnemonic = rot_json["recovery_key_mnemonic"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(new_salt, old_salt);
    assert_ne!(new_mnemonic, old_mnemonic);

    let (ok, old_after, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &old_mnemonic,
    ]);
    assert!(ok, "old verify failed: {err}");
    assert_eq!(old_after["valid"], false);

    let (ok, new_after, err) = env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &new_mnemonic,
    ]);
    assert!(ok, "new verify failed: {err}");
    assert_eq!(new_after["valid"], true);

    let (ok_old_get, _, _) = env.run_cli(&[
        "get",
        &item_id,
        "--unlock-vault",
        "--vault-passphrase",
        "PassOne!23",
    ]);
    assert!(!ok_old_get);

    let (ok, get_new, err) = env.run_cli(&[
        "get",
        &item_id,
        "--unlock-vault",
        "--recovery-key",
        &new_mnemonic,
    ]);
    assert!(ok, "get with new recovery key failed: {err}");
    assert!(
        get_new["content_inline"]
            .as_str()
            .unwrap()
            .contains("appended-via-recovery")
    );

    let rotated_bundle = env.dir.path().join("rotated-bundle.json");
    let rotated_bundle_str = rotated_bundle.to_str().unwrap();
    assert!(
        env.run_cli(&["auth", "vault-recovery-export", "--out", rotated_bundle_str])
            .0
    );

    let fresh_env = TestEnv::new();
    let (ok, imp_json, err) = fresh_env.run_cli(&[
        "auth",
        "vault-recovery-import",
        "--file",
        rotated_bundle_str,
    ]);
    assert!(ok, "import on fresh env failed: {err}");
    assert_eq!(imp_json["imported"], true);
    let (ok, v_imp, err) = fresh_env.run_cli(&[
        "auth",
        "vault-verify-recovery",
        "--recovery-key",
        &new_mnemonic,
    ]);
    assert!(ok, "verify imported recovery failed: {err}");
    assert_eq!(v_imp["valid"], true);

    let (ok_mismatch, _, _) = other_env.run_cli(&[
        "auth",
        "vault-recovery-import",
        "--file",
        rotated_bundle_str,
    ]);
    assert!(!ok_mismatch);
}

#[test]
fn cli_cache_stats_pin_evict_clear_and_get_output_and_slices() {
    let env = TestEnv::new();
    let file_a = env.dir.path().join("alpha.bin");
    let file_b = env.dir.path().join("beta.bin");
    let large_md = env.dir.path().join("large-note.md");

    let bytes_a = vec![0x41u8; 300];
    let bytes_b = vec![0x42u8; 300];
    std::fs::write(&file_a, &bytes_a).unwrap();
    std::fs::write(&file_b, &bytes_b).unwrap();

    let mut lines = Vec::new();
    for idx in 1..=5200 {
        lines.push(format!(
            "line-{idx:04}-payload-content-for-blob-backed-markdown-item"
        ));
    }
    std::fs::write(&large_md, lines.join("\n")).unwrap();

    let (ok, push_a, err) = env.run_cli(&[
        "push",
        file_a.to_str().unwrap(),
        "--title",
        "Alpha Bin",
        "--local-only",
    ]);
    assert!(ok, "push alpha failed: {err}");
    let id_a = push_a["id"].as_str().unwrap().to_string();
    let sha_a = push_a["blob_sha256"].as_str().unwrap().to_string();

    let (ok, push_b, err) = env.run_cli(&[
        "push",
        file_b.to_str().unwrap(),
        "--title",
        "Beta Bin",
        "--local-only",
    ]);
    assert!(ok, "push beta failed: {err}");
    let sha_b = push_b["blob_sha256"].as_str().unwrap().to_string();

    let (ok, push_md, err) = env.run_cli(&[
        "push",
        large_md.to_str().unwrap(),
        "--title",
        "Large Note",
        "--local-only",
    ]);
    assert!(ok, "push large md failed: {err}");
    let id_md = push_md["id"].as_str().unwrap().to_string();
    let sha_md = push_md["blob_sha256"].as_str().unwrap().to_string();

    let (ok, stats1, err) = env.run_cli(&["cache", "stats"]);
    assert!(ok, "cache stats failed: {err}");
    assert_eq!(stats1["entry_count"], 3);
    assert_eq!(stats1["pinned_count"], 0);

    let (ok, pin_res, err) = env.run_cli(&["cache", "pin", &sha_a]);
    assert!(ok, "cache pin failed: {err}");
    assert_eq!(pin_res["pinned"], true);
    assert_eq!(pin_res["found"], true);

    let out_a = env.dir.path().join("out-alpha.bin");
    let (ok, get_out, err) = env.run_cli(&["get", &id_a, "--output", out_a.to_str().unwrap()]);
    assert!(ok, "get --output failed: {err}");
    assert_eq!(get_out["bytes_written"], 300);
    assert_eq!(get_out["sha256"], sha_a);
    assert_eq!(std::fs::read(&out_a).unwrap(), bytes_a);

    let (ok, get_lines, err) = env.run_cli(&["get", &id_md, "--lines", "2-3"]);
    assert!(ok, "get --lines on blob failed: {err}");
    let content_slice = get_lines["content"].as_str().unwrap();
    assert!(content_slice.contains("line-0002"));
    assert!(content_slice.contains("line-0003"));

    let (ok, evict_res, err) = env.run_cli(&["cache", "evict", "--max-bytes", "350"]);
    assert!(ok, "cache evict failed: {err}");
    let evicted = evict_res["evicted_sha256s"].as_array().unwrap();
    assert!(evicted.iter().any(|v| v.as_str() == Some(sha_md.as_str())));
    assert!(evicted.iter().any(|v| v.as_str() == Some(sha_b.as_str())));
    assert!(!evicted.iter().any(|v| v.as_str() == Some(sha_a.as_str())));

    let (ok, stats2, err) = env.run_cli(&["cache", "stats"]);
    assert!(ok, "cache stats2 failed: {err}");
    assert_eq!(stats2["entry_count"], 1);
    assert_eq!(stats2["pinned_count"], 1);

    let (ok, unpin_res, err) = env.run_cli(&["cache", "pin", &sha_a, "--unpin"]);
    assert!(ok, "cache unpin failed: {err}");
    assert_eq!(unpin_res["pinned"], false);

    let (ok_pin2, _, err) = env.run_cli(&["cache", "pin", &sha_a]);
    assert!(ok_pin2, "re-pin failed: {err}");

    let file_c = env.dir.path().join("gamma.bin");
    std::fs::write(&file_c, vec![0x43u8; 200]).unwrap();
    assert!(
        env.run_cli(&["push", file_c.to_str().unwrap(), "--local-only"])
            .0
    );

    let (ok, clear_unpinned, err) = env.run_cli(&["cache", "clear"]);
    assert!(ok, "cache clear failed: {err}");
    assert_eq!(clear_unpinned["cleared_count"], 1);
    assert_eq!(clear_unpinned["remaining_bytes"], 300);

    let (ok, clear_all, err) = env.run_cli(&["cache", "clear", "--all"]);
    assert!(ok, "cache clear --all failed: {err}");
    assert_eq!(clear_all["cleared_count"], 1);
    assert_eq!(clear_all["remaining_bytes"], 0);
}

#[test]
fn cli_get_fields_resolves_blob_backed_jsonl() {
    let env = TestEnv::new();
    let jsonl_path = env.dir.path().join("records.jsonl");
    let mut rows = Vec::new();
    let pad = "x".repeat(256);
    for idx in 1..=1200 {
        rows.push(
            json!({
                "id": idx,
                "name": format!("row-{idx:04}"),
                "extra": pad
            })
            .to_string(),
        );
    }
    std::fs::write(&jsonl_path, rows.join("\n")).unwrap();

    let (ok, pushed, err) = env.run_cli(&[
        "push",
        jsonl_path.to_str().unwrap(),
        "--title",
        "Large JSONL",
        "--local-only",
    ]);
    assert!(ok, "push large jsonl failed: {err}");
    assert!(pushed["blob_sha256"].is_string());
    assert!(pushed["content_inline"].is_null());
    let item_id = pushed["id"].as_str().unwrap().to_string();

    let (ok, sliced, err) = env.run_cli(&["get", &item_id, "--fields", "name"]);
    assert!(ok, "get --fields on blob-backed jsonl failed: {err}");
    assert_eq!(sliced["slice_kind"], "jsonl");
    assert_eq!(sliced["total_lines"], 1200);
    let recs = sliced["records"].as_array().unwrap();
    assert!(!recs.is_empty());
    assert_eq!(recs[0]["name"], "row-0001");
    assert!(recs[0].get("extra").is_none());
    assert!(recs[0].get("id").is_none());
}

#[test]
fn cli_vault_rotate_rejects_stale_remote_params_and_unwrappable_local_items() {
    let (url, state, _srv) = spawn_mock_server();
    let profile_a = TestEnv::new();
    let profile_b = TestEnv::new();

    assert!(
        profile_a
            .run_cli(&[
                "auth",
                "login",
                "--server",
                &url,
                "--username",
                "owner",
                "--password",
                "pw",
            ])
            .0
    );
    assert!(
        profile_b
            .run_cli(&[
                "auth",
                "login",
                "--server",
                &url,
                "--username",
                "owner",
                "--password",
                "pw",
            ])
            .0
    );

    let (ok, setup_a, err) = profile_a.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "PassOne!23",
        "--sync-remote",
    ]);
    assert!(ok, "profile_a vault-setup failed: {err}");
    let salt_1 = setup_a["vault_kdf_salt"].as_str().unwrap().to_string();
    let check_1 = setup_a["vault_key_check"].as_str().unwrap().to_string();

    let (ok, sync_b, err) = profile_b.run_cli(&["auth", "vault-sync"]);
    assert!(ok, "profile_b vault-sync failed: {err}");
    assert_eq!(sync_b["vault_kdf_salt"], salt_1);

    let (ok, item_a, err) = profile_a.run_cli(&[
        "new",
        "Secret A",
        "--encrypt",
        "--vault-passphrase",
        "PassOne!23",
        "-c",
        "secret-body-a",
    ]);
    assert!(ok, "new --encrypt failed: {err}");
    assert!(item_a["id"].is_string());
    assert!(profile_a.run_cli(&["sync"]).0);

    let (ok, rot_a, err) = profile_a.run_cli(&[
        "auth",
        "vault-rotate",
        "--old-passphrase",
        "PassOne!23",
        "--new-passphrase",
        "PassTwo!45",
        "--sync-remote",
    ]);
    assert!(ok, "profile_a vault-rotate failed: {err}");
    let salt_2 = rot_a["vault_kdf_salt"].as_str().unwrap().to_string();
    let check_2 = rot_a["vault_key_check"].as_str().unwrap().to_string();

    let setup_calls_before = state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/vault/setup")
        .count();

    let (ok_b, _, err_b) = profile_b.run_cli(&[
        "auth",
        "vault-rotate",
        "--old-passphrase",
        "PassOne!23",
        "--new-passphrase",
        "PassThree!67",
        "--sync-remote",
    ]);
    assert!(!ok_b, "stale profile_b rotation must be rejected");
    assert!(
        err_b.contains("vault-sync"),
        "expected stale-vault guidance in error, got: {err_b}"
    );

    let setup_calls_after = state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/vault/setup")
        .count();
    assert_eq!(
        setup_calls_after, setup_calls_before,
        "stale profile must not call PUT /v1/auth/vault/setup"
    );

    let remote_params = state.lock().unwrap().vault_params.clone().unwrap();
    assert_eq!(remote_params["vault_kdf_salt"], salt_2);
    assert_eq!(remote_params["vault_key_check"], check_2);

    let storage_b = Storage::open(profile_b.db_path()).unwrap();
    assert_eq!(
        storage_b
            .get_sync_state("vault_kdf_salt")
            .unwrap()
            .as_deref(),
        Some(salt_1.as_str())
    );
    assert_eq!(
        storage_b
            .get_sync_state("vault_key_check")
            .unwrap()
            .as_deref(),
        Some(check_1.as_str())
    );
    drop(storage_b);

    let profile_c = TestEnv::new();
    let (url_c, state_c, _srv_c) = spawn_mock_server();
    assert!(
        profile_c
            .run_cli(&[
                "auth",
                "login",
                "--server",
                &url_c,
                "--username",
                "owner",
                "--password",
                "pw",
            ])
            .0
    );
    let (ok_c, setup_c, err_c) = profile_c.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "PassOne!23",
        "--sync-remote",
    ]);
    assert!(ok_c, "profile_c setup failed: {err_c}");
    let salt_c1 = setup_c["vault_kdf_salt"].as_str().unwrap().to_string();

    let foreign = setup_vault_credentials("ForeignPass!99", KdfParams::interactive()).unwrap();
    let foreign_enc = encrypt_inline_item(
        &foreign.vmk,
        "vk_1",
        "foreign-item-1",
        "Foreign Title",
        Some("Foreign Body"),
    )
    .unwrap();
    let storage_c = Storage::open(profile_c.db_path()).unwrap();
    storage_c
        .create_item(
            ItemCreate {
                id: Some("foreign-item-1".to_string()),
                folder_id: None,
                kind: ItemKind::Markdown,
                mime_type: Some("text/markdown".to_string()),
                title: Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
                content_inline: foreign_enc.content_inline,
                blob_sha256: None,
                metadata: None,
                extracted_text: None,
                encryption_mode: EncryptionMode::E2eeV1,
                encryption_meta: Some(serde_json::to_value(&foreign_enc.encryption_meta).unwrap()),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: Some(false),
                tags: None,
                tag_ids: None,
            },
            "owner",
            1000,
        )
        .unwrap();
    drop(storage_c);

    let (ok_rot_c, _, err_rot_c) = profile_c.run_cli(&[
        "auth",
        "vault-rotate",
        "--old-passphrase",
        "PassOne!23",
        "--new-passphrase",
        "PassTwo!45",
        "--sync-remote",
    ]);
    assert!(
        !ok_rot_c,
        "rotation with unwrappable local item must fail before PUT /v1/auth/vault/setup"
    );
    assert!(err_rot_c.contains("foreign-item-1"), "got: {err_rot_c}");

    let c_setup_puts = state_c
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/vault/setup")
        .count();
    assert_eq!(c_setup_puts, 1);
    assert_eq!(
        state_c.lock().unwrap().vault_params.as_ref().unwrap()["vault_kdf_salt"],
        salt_c1
    );
    let storage_c_after = Storage::open(profile_c.db_path()).unwrap();
    assert_eq!(
        storage_c_after
            .get_sync_state("vault_kdf_salt")
            .unwrap()
            .as_deref(),
        Some(salt_c1.as_str())
    );
}

#[test]
fn cli_vault_rotate_treats_transient_push_retry_as_incomplete_and_recovers_via_sync() {
    for transient_status in [503_u16, 429_u16] {
        let (url, state, _srv) = spawn_mock_server();
        let env = TestEnv::new();

        assert!(
            env.run_cli(&[
                "auth",
                "login",
                "--server",
                &url,
                "--username",
                "owner",
                "--password",
                "pw",
            ])
            .0
        );
        let (ok, _, err) = env.run_cli(&[
            "auth",
            "vault-setup",
            "--passphrase",
            "PassOne!23",
            "--sync-remote",
        ]);
        assert!(ok, "vault-setup failed: {err}");

        let (ok, item_res, err) = env.run_cli(&[
            "new",
            "Secret Transient",
            "--encrypt",
            "--vault-passphrase",
            "PassOne!23",
            "-c",
            "secret-transient-body",
        ]);
        assert!(ok, "new --encrypt failed: {err}");
        let item_id = item_res["id"].as_str().unwrap().to_string();
        assert!(env.run_cli(&["sync"]).0);
        let pre_wrapped = state.lock().unwrap().items[&item_id]["encryption_meta"]["wrapped_dek"]
            .as_str()
            .unwrap()
            .to_string();

        state
            .lock()
            .unwrap()
            .push_override_statuses
            .push_back(transient_status);

        let (ok_rot, out_rot, err_rot) = env.run_cli(&[
            "auth",
            "vault-rotate",
            "--old-passphrase",
            "PassOne!23",
            "--new-passphrase",
            "PassTwo!45",
            "--sync-remote",
        ]);
        assert!(
            !ok_rot,
            "vault-rotate must fail when post-rotation push hits HTTP {transient_status}; out={out_rot}"
        );
        assert!(
            err_rot.contains("typica sync") && err_rot.contains("retried: 1"),
            "expected recoverable incomplete-rotation error, got: {err_rot}"
        );
        assert_eq!(out_rot["rotated"], true);
        assert_eq!(out_rot["local_rotated"], true);
        assert_eq!(out_rot["synced_remote"], false);
        assert_eq!(out_rot["incomplete_remote_rotation"], true);
        assert_eq!(out_rot["rekeyed_items"], 1);
        assert_eq!(out_rot["pending_outbox"], 1);
        let recovery_mnemonic = out_rot["recovery_key_mnemonic"]
            .as_str()
            .expect("recovery_key_mnemonic on incomplete rotation");
        let recovery_base32 = out_rot["recovery_key_base32"]
            .as_str()
            .expect("recovery_key_base32 on incomplete rotation");
        assert_eq!(recovery_mnemonic.split_whitespace().count(), 24);
        assert!(!recovery_base32.is_empty());

        let (ok_ver, ver_res, err_ver) = env.run_cli(&[
            "auth",
            "vault-verify-recovery",
            "--recovery-key",
            recovery_mnemonic,
        ]);
        assert!(ok_ver, "vault-verify-recovery failed: {err_ver}");
        assert_eq!(ver_res["valid"], true);

        let (ok_get_rec, get_rec_res, err_get_rec) = env.run_cli(&[
            "get",
            &item_id,
            "--unlock-vault",
            "--recovery-key",
            recovery_base32,
        ]);
        assert!(
            ok_get_rec,
            "get with new recovery key failed: {err_get_rec}"
        );
        assert_eq!(get_rec_res["content_inline"], "secret-transient-body");

        let storage = Storage::open(env.db_path()).unwrap();
        assert_eq!(storage.count_outbox_pending().unwrap(), 1);
        drop(storage);

        std::thread::sleep(std::time::Duration::from_millis(600));
        let (ok_sync, sync_res, err_sync) =
            env.run_cli(&["sync", "--unlock-vault", "--vault-passphrase", "PassTwo!45"]);
        assert!(ok_sync, "recovery sync failed: {err_sync}");
        assert_eq!(sync_res["pushed_acked"], 1);
        assert_eq!(sync_res["outbox_pending"], 0);

        let post_wrapped = state.lock().unwrap().items[&item_id]["encryption_meta"]["wrapped_dek"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(post_wrapped, pre_wrapped);
    }
}

#[test]
fn cli_sync_pull_only_preserves_local_only_blob_until_synced_and_acked() {
    let (url, state, _srv) = spawn_mock_server();
    let env = TestEnv::new();

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--username",
            "owner",
            "--password",
            "pw",
        ])
        .0
    );

    let big_bytes = vec![0x5Au8; 1_500_000];
    let big_path = env.dir.path().join("local-only-huge.bin");
    std::fs::write(&big_path, &big_bytes).unwrap();

    let (ok_push, pushed, err_push) = env.run_cli(&[
        "push",
        big_path.to_str().unwrap(),
        "--title",
        "Local Only Huge",
        "--local-only",
    ]);
    assert!(ok_push, "push --local-only failed: {err_push}");
    let item_id = pushed["id"].as_str().unwrap().to_string();
    let sha = pushed["blob_sha256"].as_str().unwrap().to_string();

    let (ok_pull, pull_res, err_pull) = env.run_cli(&["sync", "--pull-only", "--blob-max-mb", "1"]);
    assert!(ok_pull, "sync --pull-only failed: {err_pull}");
    assert_eq!(pull_res["cache_evicted_blobs"], 0);

    let (ok_stats1, stats1, _) = env.run_cli(&["cache", "stats"]);
    assert!(ok_stats1);
    assert_eq!(stats1["entry_count"], 1);
    assert_eq!(stats1["total_bytes"], 1_500_000);

    let out_before_sync = env.dir.path().join("before-sync.bin");
    let (ok_get1, _, err_get1) = env.run_cli(&[
        "get",
        &item_id,
        "--output",
        out_before_sync.to_str().unwrap(),
    ]);
    assert!(ok_get1, "get before sync failed: {err_get1}");
    assert_eq!(std::fs::read(&out_before_sync).unwrap(), big_bytes);

    let (ok_sync, sync_res, err_sync) = env.run_cli(&["sync", "--blob-max-mb", "1"]);
    assert!(ok_sync, "sync failed: {err_sync}");
    assert_eq!(sync_res["pushed_acked"], 1);
    assert_eq!(sync_res["outbox_pending"], 0);
    assert_eq!(sync_res["cache_evicted_blobs"], 1);
    assert_eq!(sync_res["cache_evicted_bytes"], 1_500_000);
    assert!(state.lock().unwrap().blobs.contains_key(&sha));

    let (ok_stats2, stats2, _) = env.run_cli(&["cache", "stats"]);
    assert!(ok_stats2);
    assert_eq!(stats2["entry_count"], 0);
    assert_eq!(stats2["total_bytes"], 0);
}

#[test]
fn cli_vault_rotate_rejects_unwrappable_remote_revision_before_setup() {
    let (url, state, _srv) = spawn_mock_server();
    let env = TestEnv::new();

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--username",
            "owner",
            "--password",
            "pw",
        ])
        .0
    );
    let (ok_setup, setup_json, err_setup) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "PassOne!23",
        "--sync-remote",
    ]);
    assert!(ok_setup, "vault-setup failed: {err_setup}");
    let initial_salt = setup_json["vault_kdf_salt"].as_str().unwrap().to_string();

    let (ok_item, item_json, err_item) = env.run_cli(&[
        "new",
        "Remote Rev Item",
        "--encrypt",
        "--vault-passphrase",
        "PassOne!23",
        "-c",
        "valid-body",
    ]);
    assert!(ok_item, "new --encrypt failed: {err_item}");
    let item_id = item_json["id"].as_str().unwrap().to_string();
    assert!(env.run_cli(&["sync"]).0);

    let foreign = setup_vault_credentials("ForeignPass!99", KdfParams::interactive()).unwrap();
    let foreign_enc = encrypt_inline_item(
        &foreign.vmk,
        "vk_1",
        &item_id,
        "Foreign Title",
        Some("Foreign Body"),
    )
    .unwrap();
    {
        let mut guard = state.lock().unwrap();
        let revs = guard.revisions.get_mut(&item_id).unwrap();
        revs.push(json!({
            "id": "rev-corrupt-remote",
            "item_id": item_id,
            "revision": 99,
            "kind": "markdown",
            "mime_type": "text/markdown",
            "title": ENCRYPTED_TITLE_PLACEHOLDER,
            "content_inline": foreign_enc.content_inline,
            "blob_sha256": null,
            "metadata": {},
            "encryption_mode": "e2ee_v1",
            "encryption_meta": serde_json::to_value(&foreign_enc.encryption_meta).unwrap(),
            "actor": "owner",
            "created_at": 1700000005000_i64
        }));
    }

    let setup_calls_before = state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/vault/setup")
        .count();

    let (ok_rot, _, err_rot) = env.run_cli(&[
        "auth",
        "vault-rotate",
        "--old-passphrase",
        "PassOne!23",
        "--new-passphrase",
        "PassTwo!45",
        "--sync-remote",
    ]);
    assert!(
        !ok_rot,
        "rotation must abort when remote revision cannot be unwrapped"
    );
    assert!(err_rot.contains("rev-corrupt-remote"), "got: {err_rot}");

    let setup_calls_after = state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/vault/setup")
        .count();
    assert_eq!(setup_calls_after, setup_calls_before);

    let storage = Storage::open(env.db_path()).unwrap();
    assert_eq!(
        storage.get_sync_state("vault_kdf_salt").unwrap().as_deref(),
        Some(initial_salt.as_str())
    );
}

#[test]
fn cli_push_multipart_and_sync_watch_flag_validation_and_timeout() {
    let (url, state, _srv) = spawn_mock_server();
    {
        let mut guard = state.lock().unwrap();
        guard.multipart_threshold_bytes = Some(100);
        guard.multipart_part_size_bytes = Some(64);
    }
    let env = TestEnv::new();

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--username",
            "owner",
            "--password",
            "pw",
        ])
        .0
    );

    let payload = vec![0x4Du8; 200];
    let file_path = env.dir.path().join("multipart-clip.mp4");
    std::fs::write(&file_path, &payload).unwrap();
    let (ok_push, push_res, err_push) = env.run_cli(&[
        "push",
        file_path.to_str().unwrap(),
        "--title",
        "Multipart Clip",
    ]);
    assert!(ok_push, "multipart push failed: {err_push}");
    let sha = push_res["blob_sha256"].as_str().unwrap().to_string();
    assert_eq!(state.lock().unwrap().blobs.get(&sha), Some(&payload));

    {
        let guard = state.lock().unwrap();
        let part_puts = guard
            .requests
            .iter()
            .filter(|(m, p, _)| {
                m == "PUT" && p.contains("/v1/blobs/multipart/") && p.contains("/part/")
            })
            .count();
        assert_eq!(part_puts, 4);
    }

    let (ok_bad1, _, err_bad1) = env.run_cli(&["sync", "--push-only", "--watch"]);
    assert!(!ok_bad1);
    assert!(err_bad1.contains("--push-only and --watch"), "{err_bad1}");

    let (ok_bad2, _, err_bad2) = env.run_cli(&["sync", "--max-events", "1"]);
    assert!(!ok_bad2);
    assert!(err_bad2.contains("--watch"), "{err_bad2}");

    let (ok_bad3, _, err_bad3) = env.run_cli(&["sync", "--watch-timeout-secs", "1"]);
    assert!(!ok_bad3);
    assert!(err_bad3.contains("--watch"), "{err_bad3}");

    let (ok_watch, watch_res, err_watch) = env.run_cli(&[
        "sync",
        "--watch",
        "--pull-only",
        "--watch-timeout-secs",
        "1",
    ]);
    assert!(ok_watch, "watch timeout failed: {err_watch}");
    assert_eq!(watch_res["watched"], true);
    assert_eq!(watch_res["stop_reason"], "timeout");
    assert_eq!(watch_res["events_received"], 0);
}

#[test]
fn cli_graph_hybrid_search_and_ai_subcommands_with_vault_isolation() {
    let (url, state, _srv) = spawn_mock_server();
    {
        let mut g = state.lock().unwrap();
        g.dynamic_search = true;
    }
    let env = TestEnv::new();

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--username",
            "owner",
            "--password",
            "pw",
        ])
        .0
    );

    let (ok_setup, _, err_setup) =
        env.run_cli(&["auth", "vault-setup", "--passphrase", "CliGraphVault!99"]);
    assert!(ok_setup, "vault-setup failed: {err_setup}");

    let storage = Storage::open(env.db_path()).unwrap();
    let folder_work = storage
        .create_folder(
            FolderCreate {
                id: Some("cli-folder-work".to_owned()),
                parent_id: None,
                name: "Work".to_owned(),
                icon: None,
                sort_order: Some(0),
                is_vault: Some(false),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    let folder_vault = storage
        .create_folder(
            FolderCreate {
                id: Some("cli-folder-vault".to_owned()),
                parent_id: None,
                name: "Vault".to_owned(),
                icon: None,
                sort_order: Some(1),
                is_vault: Some(true),
                ai_index_policy: None,
            },
            100,
        )
        .unwrap();
    drop(storage);

    let (ok_a, item_a, err_a) = env.run_cli(&[
        "new",
        "Architecture",
        "--id",
        "cli-node-a",
        "--folder",
        &folder_work.id,
        "--content",
        "Overview note",
    ]);
    assert!(ok_a, "new item a failed: {err_a}");
    assert_eq!(item_a["id"], "cli-node-a");

    let (ok_b, _, err_b) = env.run_cli(&[
        "new",
        "Roadmap",
        "--id",
        "cli-node-b",
        "--content",
        "Depends on [[cli-node-a]]",
    ]);
    assert!(ok_b, "new item b failed: {err_b}");

    let (ok_v, _, err_v) = env.run_cli(&[
        "new",
        "Secret Vault Note",
        "--id",
        "cli-node-vault",
        "--folder",
        &folder_vault.id,
        "--content",
        "Private vault note",
        "--vault-passphrase",
        "CliGraphVault!99",
    ]);
    assert!(ok_v, "new vault item failed: {err_v}");

    let (ok_g_local, g_local, err_g_local) = env.run_cli(&["graph"]);
    assert!(ok_g_local, "local graph failed: {err_g_local}");
    let local_ids: std::collections::HashSet<&str> = g_local["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();
    assert_eq!(
        local_ids,
        std::collections::HashSet::from(["cli-node-a", "cli-node-b"])
    );
    assert_eq!(g_local["edges"].as_array().unwrap().len(), 1);

    let (ok_g_locked, g_locked, err_g_locked) = env.run_cli(&["graph", "--include-vault"]);
    assert!(ok_g_locked, "locked --include-vault failed: {err_g_locked}");
    let locked_ids: std::collections::HashSet<&str> = g_locked["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();
    assert!(!locked_ids.contains("cli-node-vault"));

    let (ok_g_unlocked, g_unlocked, err_g_unlocked) = env.run_cli(&[
        "graph",
        "--include-vault",
        "--unlock-vault",
        "--vault-passphrase",
        "CliGraphVault!99",
    ]);
    assert!(ok_g_unlocked, "unlocked graph failed: {err_g_unlocked}");
    let unlocked_nodes = g_unlocked["nodes"].as_array().unwrap();
    let unlocked_vault = unlocked_nodes
        .iter()
        .find(|n| n["id"] == "cli-node-vault")
        .expect("vault node included when unlocked");
    assert_eq!(unlocked_vault["title"], "Secret Vault Note");
    assert_eq!(unlocked_vault["from_vault"], true);

    let (ok_g_folder, g_folder, err_g_folder) =
        env.run_cli(&["graph", "--folder", &folder_work.id]);
    assert!(ok_g_folder, "folder graph failed: {err_g_folder}");
    assert_eq!(g_folder["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(g_folder["edges"].as_array().unwrap().len(), 0);

    {
        let mut g = state.lock().unwrap();
        g.items.insert(
            "cli-node-a".to_owned(),
            json!({
                "id": "cli-node-a",
                "title": "Architecture",
                "kind": "markdown",
                "mime_type": "text/markdown",
                "folder_id": folder_work.id,
                "content_inline": "Overview note",
                "encryption_mode": "none"
            }),
        );
        g.remote_graph = Some(json!({
            "nodes": [
                {
                    "id": "cli-node-a",
                    "title": "Architecture",
                    "kind": "markdown",
                    "folder_id": folder_work.id,
                    "pinned": false,
                    "updated_at": 100
                },
                {
                    "id": "cli-node-vault",
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "folder_id": folder_vault.id,
                    "pinned": false,
                    "updated_at": 101
                }
            ],
            "edges": [
                {
                    "source": "cli-node-vault",
                    "target": "cli-node-a",
                    "link_type": "reference",
                    "context_snippet": null
                }
            ]
        }));
        g.ai_statuses.insert(
            "cli-node-a".to_owned(),
            json!({
                "item_id": "cli-node-a",
                "ai_index_status": "indexed",
                "ai_enabled": true,
                "policy_reason": null,
                "revision": 1,
                "updated_at": 100
            }),
        );
    }

    let (ok_g_remote, g_remote, err_g_remote) = env.run_cli(&["graph", "--remote"]);
    assert!(ok_g_remote, "remote graph failed: {err_g_remote}");
    let remote_nodes = g_remote["nodes"].as_array().unwrap();
    assert_eq!(remote_nodes.len(), 1);
    assert_eq!(remote_nodes[0]["id"], "cli-node-a");
    assert_eq!(g_remote["edges"].as_array().unwrap().len(), 0);

    let (ok_s_fts, s_fts, err_s_fts) = env.run_cli(&[
        "search",
        "Overview",
        "--remote",
        "--mode",
        "fts",
        "--folder",
        &folder_work.id,
        "--kind",
        "markdown",
    ]);
    assert!(ok_s_fts, "remote search fts failed: {err_s_fts}");
    assert_eq!(s_fts["mode_requested"], "keyword");
    assert_eq!(s_fts["mode_used"], "fts5_only");
    assert_eq!(s_fts["total"], 1);

    let (ok_s_sem, s_sem, err_s_sem) =
        env.run_cli(&["search", "Overview", "--remote", "--mode", "semantic"]);
    assert!(ok_s_sem, "remote search semantic failed: {err_s_sem}");
    assert_eq!(s_sem["mode_requested"], "semantic");
    assert_eq!(s_sem["mode_used"], "semantic_only");

    let (ok_ai_status, ai_status, err_ai_status) = env.run_cli(&["ai", "status", "cli-node-a"]);
    assert!(ok_ai_status, "ai status failed: {err_ai_status}");
    assert_eq!(ai_status["item_id"], "cli-node-a");
    assert_eq!(ai_status["ai_index_status"], "indexed");

    let (ok_ai_reindex, ai_reindex, err_ai_reindex) = env.run_cli(&["ai", "reindex", "cli-node-a"]);
    assert!(ok_ai_reindex, "ai reindex failed: {err_ai_reindex}");
    assert_eq!(ai_reindex["queued"], true);
    assert_eq!(ai_reindex["ai_index_status"], "pending");

    let (ok_v_status, _, _) = env.run_cli(&["ai", "status", "cli-node-vault"]);
    assert!(!ok_v_status, "vault item ai status must fail locally");
    let (ok_v_reindex, _, _) = env.run_cli(&["ai", "reindex", "cli-node-vault"]);
    assert!(!ok_v_reindex, "vault item ai reindex must fail locally");

    let reqs = &state.lock().unwrap().requests;
    assert!(!reqs.iter().any(|(_, p, _)| p.contains("cli-node-vault")));
}

#[test]
fn cli_config_get_set_and_ai_policy_commands() {
    let env = TestEnv::new();
    let (url, state, _srv) = spawn_mock_server();
    {
        let mut g = state.lock().unwrap();
        g.folder_scoped_token = Some("scoped_cli_tok".to_string());
    }

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--token",
            "owner_cli_tok",
        ])
        .0
    );

    let (ok_missing, _, err_missing) = env.run_cli(&["config", "get", "theme.active"]);
    assert!(!ok_missing, "missing config key should fail");
    assert!(
        err_missing.to_ascii_lowercase().contains("not found"),
        "expected not found error, got: {err_missing}"
    );

    let (ok_set1, set1, err_set1) = env.run_cli(&["config", "set", "theme.active", r#""nord""#]);
    assert!(ok_set1, "config set failed: {err_set1}");
    assert_eq!(set1["key"], "theme.active");
    assert_eq!(set1["value"], "nord");
    assert_eq!(set1["revision"], 1);

    let (ok_get1, get1, err_get1) = env.run_cli(&["config", "get", "theme.active"]);
    assert!(ok_get1, "config get failed: {err_get1}");
    assert_eq!(get1["key"], "theme.active");
    assert_eq!(get1["value"], "nord");
    assert_eq!(get1["revision"], 1);

    let (ok_local, local_val, err_local) =
        env.run_cli(&["config", "get", "theme.active", "--local"]);
    assert!(ok_local, "local cached config get failed: {err_local}");
    assert_eq!(local_val["value"], "nord");
    assert_eq!(local_val["revision"], 1);

    let (ok_set2, set2, err_set2) = env.run_cli(&[
        "config",
        "set",
        "theme.active",
        r#"{"name":"dracula"}"#,
        "--base-revision",
        "1",
    ]);
    assert!(ok_set2, "config set with base_revision failed: {err_set2}");
    assert_eq!(set2["revision"], 2);
    assert_eq!(set2["value"]["name"], "dracula");

    let (ok_conflict, _, err_conflict) = env.run_cli(&[
        "config",
        "set",
        "theme.active",
        r#""light""#,
        "--base-revision",
        "1",
    ]);
    assert!(
        !ok_conflict,
        "stale base_revision should fail with conflict"
    );
    assert!(
        err_conflict.to_ascii_lowercase().contains("conflict"),
        "expected conflict error, got: {err_conflict}"
    );

    let (ok_bad_json, _, _) = env.run_cli(&["config", "set", "theme.active", "not-json"]);
    assert!(!ok_bad_json, "invalid JSON must fail");

    let (ok_pol_def, pol_def, err_pol_def) = env.run_cli(&["ai", "policy"]);
    assert!(ok_pol_def, "ai policy default get failed: {err_pol_def}");
    assert_eq!(pol_def["key"], "ai.global_enabled");
    assert_eq!(pol_def["enabled"], true);
    assert_eq!(pol_def["configured"], false);

    let (ok_pol_dis, pol_dis, err_pol_dis) = env.run_cli(&["ai", "policy", "--disable"]);
    assert!(ok_pol_dis, "ai policy --disable failed: {err_pol_dis}");
    assert_eq!(pol_dis["enabled"], false);
    assert_eq!(pol_dis["configured"], true);
    assert_eq!(pol_dis["revision"], 1);
    assert_eq!(
        state.lock().unwrap().configs["ai.global_enabled"]["value"],
        json!(false)
    );

    let (ok_pol_get, pol_get, err_pol_get) = env.run_cli(&["ai", "policy"]);
    assert!(
        ok_pol_get,
        "ai policy get after disable failed: {err_pol_get}"
    );
    assert_eq!(pol_get["enabled"], false);
    assert_eq!(pol_get["revision"], 1);

    let (ok_pol_en, pol_en, err_pol_en) =
        env.run_cli(&["ai", "policy", "--enable", "--base-revision", "1"]);
    assert!(ok_pol_en, "ai policy --enable failed: {err_pol_en}");
    assert_eq!(pol_en["enabled"], true);
    assert_eq!(pol_en["revision"], 2);
    assert_eq!(
        state.lock().unwrap().configs["ai.global_enabled"]["value"],
        json!(true)
    );

    let (ok_both, _, _) = env.run_cli(&["ai", "policy", "--enable", "--disable"]);
    assert!(!ok_both, "--enable and --disable must conflict");

    let (ok_scope_get, _, err_scope_get) =
        env.run_cli(&["--token", "scoped_cli_tok", "config", "get", "theme.active"]);
    assert!(!ok_scope_get, "folder-scoped token config get must fail");
    assert!(
        err_scope_get.contains("403") || err_scope_get.to_ascii_lowercase().contains("forbidden"),
        "expected 403 forbidden error, got: {err_scope_get}"
    );

    let (ok_scope_ai, _, err_scope_ai) =
        env.run_cli(&["--token", "scoped_cli_tok", "ai", "policy", "--disable"]);
    assert!(!ok_scope_ai, "folder-scoped token ai policy must fail");
    assert!(
        err_scope_ai.contains("403") || err_scope_ai.to_ascii_lowercase().contains("forbidden"),
        "expected 403 forbidden error, got: {err_scope_ai}"
    );
}

#[test]
fn cli_local_config_and_ai_policy_infer_cached_base_revision() {
    let env = TestEnv::new();
    let (url, _state, _srv) = spawn_mock_server();

    assert!(
        env.run_cli(&[
            "auth",
            "login",
            "--server",
            &url,
            "--token",
            "owner_cli_tok",
        ])
        .0
    );

    let (ok_set1, _, err_set1) = env.run_cli(&["config", "set", "theme.active", r#""nord""#]);
    assert!(ok_set1, "initial config set failed: {err_set1}");
    let (ok_set2, set2, err_set2) = env.run_cli(&[
        "config",
        "set",
        "theme.active",
        r#""ocean""#,
        "--base-revision",
        "1",
    ]);
    assert!(ok_set2, "second config set failed: {err_set2}");
    assert_eq!(set2["revision"], 2);

    let (ok_ai_init, ai_init, err_ai_init) = env.run_cli(&["ai", "policy", "--enable"]);
    assert!(ok_ai_init, "initial ai policy failed: {err_ai_init}");
    assert_eq!(ai_init["revision"], 1);

    let (ok_local_theme, local_theme, err_local_theme) =
        env.run_cli(&["config", "set", "theme.active", r#""dracula""#, "--local"]);
    assert!(
        ok_local_theme,
        "local config set without --base-revision failed: {err_local_theme}"
    );
    assert_eq!(local_theme["value"], "dracula");
    assert_eq!(local_theme["revision"], 3);

    let (ok_local_ai, local_ai, err_local_ai) =
        env.run_cli(&["ai", "policy", "--disable", "--local"]);
    assert!(
        ok_local_ai,
        "local ai policy without --base-revision failed: {err_local_ai}"
    );
    assert_eq!(local_ai["enabled"], false);
    assert_eq!(local_ai["revision"], 2);

    let (ok_local_theme_2, local_theme_2, err_local_theme_2) =
        env.run_cli(&["config", "set", "theme.active", r#""paper""#, "--local"]);
    assert!(
        ok_local_theme_2,
        "second local config set failed: {err_local_theme_2}"
    );
    assert_eq!(local_theme_2["revision"], 4);

    let (ok_local_new, local_new, err_local_new) =
        env.run_cli(&["config", "set", "editor.tab_size", "4", "--local"]);
    assert!(
        ok_local_new,
        "local config set for uncached key failed: {err_local_new}"
    );
    assert_eq!(local_new["revision"], 1);

    let storage = Storage::open(env.db_path()).expect("open storage");
    let outbox = storage.peek_outbox(20, i64::MAX).expect("peek outbox");
    assert_eq!(outbox.len(), 4);

    assert_eq!(outbox[0].entity_id.as_deref(), Some("theme.active"));
    assert_eq!(outbox[0].op, SyncOp::Upsert);
    assert_eq!(outbox[0].base_revision, Some(2));

    assert_eq!(outbox[1].entity_id.as_deref(), Some("ai.global_enabled"));
    assert_eq!(outbox[1].op, SyncOp::Upsert);
    assert_eq!(outbox[1].base_revision, Some(1));

    assert_eq!(outbox[2].entity_id.as_deref(), Some("theme.active"));
    assert_eq!(outbox[2].op, SyncOp::Upsert);
    assert_eq!(outbox[2].base_revision, Some(3));

    assert_eq!(outbox[3].entity_id.as_deref(), Some("editor.tab_size"));
    assert_eq!(outbox[3].op, SyncOp::Upsert);
    assert_eq!(outbox[3].base_revision, None);
}

#[test]
fn cli_folder_and_tag_organization_subcommands() {
    let env = TestEnv::new();

    let (ok_f1, f1, err_f1) = env.run_cli(&[
        "folder",
        "new",
        "Work",
        "--id",
        "cli-fld-work",
        "--icon",
        "briefcase",
        "--sort-order",
        "3",
        "--ai-policy",
        "enabled",
    ]);
    assert!(ok_f1, "folder new failed: {err_f1}");
    assert_eq!(f1["id"], "cli-fld-work");
    assert_eq!(f1["name"], "Work");
    assert_eq!(f1["icon"], "briefcase");
    assert_eq!(f1["sort_order"], 3);
    assert_eq!(f1["is_vault"], false);
    assert_eq!(f1["ai_index_policy"], "enabled");

    let (ok_f2, f2, err_f2) = env.run_cli(&[
        "folder",
        "new",
        "Projects",
        "--id",
        "cli-fld-proj",
        "--parent",
        "cli-fld-work",
    ]);
    assert!(ok_f2, "folder new child failed: {err_f2}");
    assert_eq!(f2["parent_id"], "cli-fld-work");

    let (ok_fv, fv, err_fv) =
        env.run_cli(&["folder", "new", "Vault", "--id", "cli-fld-vault", "--vault"]);
    assert!(ok_fv, "folder new vault failed: {err_fv}");
    assert_eq!(fv["is_vault"], true);

    let (ok_ls_all, ls_all, err_ls_all) = env.run_cli(&["folder", "ls"]);
    assert!(ok_ls_all, "folder ls failed: {err_ls_all}");
    assert_eq!(ls_all["count"], 3);
    assert_eq!(ls_all["folders"].as_array().map(Vec::len), Some(3));

    let (ok_ls_parity, ls_parity, err_ls_parity) = env.run_cli(&["ls", "folders"]);
    assert!(ok_ls_parity, "ls folders failed: {err_ls_parity}");
    assert_eq!(ls_all, ls_parity);

    let (ok_ls_child, ls_child, err_ls_child) =
        env.run_cli(&["folder", "ls", "--parent", "cli-fld-work"]);
    assert!(ok_ls_child, "folder ls --parent failed: {err_ls_child}");
    assert_eq!(ls_child["count"], 1);
    assert_eq!(ls_child["folders"][0]["id"], "cli-fld-proj");

    let (ok_upd, upd, err_upd) = env.run_cli(&[
        "folder",
        "update",
        "cli-fld-proj",
        "--name",
        "Active Projects",
        "--clear-parent",
        "--icon",
        "star",
        "--sort-order",
        "10",
        "--ai-policy",
        "disabled",
    ]);
    assert!(ok_upd, "folder update failed: {err_upd}");
    assert_eq!(upd["name"], "Active Projects");
    assert_eq!(upd["parent_id"], Value::Null);
    assert_eq!(upd["icon"], "star");
    assert_eq!(upd["sort_order"], 10);
    assert_eq!(upd["ai_index_policy"], "disabled");

    let (ok_clr_icon, clr_icon, err_clr_icon) =
        env.run_cli(&["folder", "update", "cli-fld-proj", "--clear-icon"]);
    assert!(
        ok_clr_icon,
        "folder update --clear-icon failed: {err_clr_icon}"
    );
    assert_eq!(clr_icon["icon"], Value::Null);

    let (ok_move_back, _, err_move_back) = env.run_cli(&[
        "folder",
        "update",
        "cli-fld-proj",
        "--parent",
        "cli-fld-work",
    ]);
    assert!(ok_move_back, "folder move back failed: {err_move_back}");

    let (ok_cycle, _, err_cycle) = env.run_cli(&[
        "folder",
        "update",
        "cli-fld-work",
        "--parent",
        "cli-fld-proj",
    ]);
    assert!(!ok_cycle, "folder cycle update must fail");
    assert!(
        err_cycle.to_ascii_lowercase().contains("cycle"),
        "expected cycle error, got: {err_cycle}"
    );

    let (ok_plain, _, err_plain) = env.run_cli(&[
        "new",
        "Plain in folder",
        "--id",
        "cli-plain-in-proj",
        "--folder",
        "cli-fld-proj",
        "--content",
        "plain text",
    ]);
    assert!(ok_plain, "new plain item failed: {err_plain}");

    let (ok_vault_move, _, err_vault_move) = env.run_cli(&[
        "folder",
        "update",
        "cli-fld-work",
        "--parent",
        "cli-fld-vault",
    ]);
    assert!(
        !ok_vault_move,
        "moving folder with unencrypted item into vault folder must fail"
    );
    assert!(
        err_vault_move.to_ascii_lowercase().contains("vault"),
        "expected vault error, got: {err_vault_move}"
    );

    let (ok_conflict, _, _) = env.run_cli(&[
        "folder",
        "update",
        "cli-fld-proj",
        "--parent",
        "cli-fld-work",
        "--clear-parent",
    ]);
    assert!(!ok_conflict, "--parent and --clear-parent must conflict");

    let (ok_rm_soft, rm_soft, err_rm_soft) = env.run_cli(&["folder", "rm", "cli-fld-proj"]);
    assert!(ok_rm_soft, "folder rm soft failed: {err_rm_soft}");
    assert_eq!(rm_soft["ok"], true);
    assert_eq!(rm_soft["id"], "cli-fld-proj");
    assert_eq!(rm_soft["permanent"], false);

    let (ok_ls_active, ls_active, _) = env.run_cli(&["folder", "ls"]);
    assert_eq!(ls_active["count"], 2);
    assert!(ok_ls_active);

    let (ok_ls_inc, ls_inc, _) = env.run_cli(&["folder", "ls", "--include-deleted"]);
    assert!(ok_ls_inc);
    assert_eq!(ls_inc["count"], 3);

    let (ok_rm_perm, rm_perm, err_rm_perm) =
        env.run_cli(&["folder", "rm", "cli-fld-proj", "--permanent"]);
    assert!(ok_rm_perm, "folder rm perm failed: {err_rm_perm}");
    assert_eq!(rm_perm["ok"], true);
    assert_eq!(rm_perm["permanent"], true);

    let (ok_ls_after_perm, ls_after_perm, _) = env.run_cli(&["folder", "ls", "--include-deleted"]);
    assert!(ok_ls_after_perm);
    assert_eq!(ls_after_perm["count"], 2);

    let (ok_t1, t1, err_t1) = env.run_cli(&[
        "tag",
        "new",
        "research/ml",
        "--id",
        "cli-tag-1",
        "--color",
        "#336699",
    ]);
    assert!(ok_t1, "tag new failed: {err_t1}");
    assert_eq!(t1["id"], "cli-tag-1");
    assert_eq!(t1["name"], "research/ml");
    assert_eq!(t1["color"], "#336699");

    let (ok_t2, t2, err_t2) = env.run_cli(&["tag", "new", "ops", "--id", "cli-tag-2"]);
    assert!(ok_t2, "tag new 2 failed: {err_t2}");
    assert_eq!(t2["id"], "cli-tag-2");

    let (ok_tls, tls, err_tls) = env.run_cli(&["tag", "ls"]);
    assert!(ok_tls, "tag ls failed: {err_tls}");
    assert_eq!(tls["count"], 2);

    let (ok_tls_parity, tls_parity, _) = env.run_cli(&["ls", "tags"]);
    assert!(ok_tls_parity);
    assert_eq!(tls, tls_parity);

    let (ok_tls_q, tls_q, err_tls_q) = env.run_cli(&["tag", "ls", "--query", "research"]);
    assert!(ok_tls_q, "tag ls --query failed: {err_tls_q}");
    assert_eq!(tls_q["count"], 1);
    assert_eq!(tls_q["tags"][0]["id"], "cli-tag-1");

    let (ok_trm_soft, trm_soft, err_trm_soft) = env.run_cli(&["tag", "rm", "cli-tag-1"]);
    assert!(ok_trm_soft, "tag rm soft failed: {err_trm_soft}");
    assert_eq!(trm_soft["ok"], true);
    assert_eq!(trm_soft["id"], "cli-tag-1");
    assert_eq!(trm_soft["permanent"], false);

    let (ok_tls_after_soft, tls_after_soft, _) = env.run_cli(&["tag", "ls"]);
    assert!(ok_tls_after_soft);
    assert_eq!(tls_after_soft["count"], 1);

    let (ok_tls_inc, tls_inc, _) = env.run_cli(&["tag", "ls", "--include-deleted"]);
    assert!(ok_tls_inc);
    assert_eq!(tls_inc["count"], 2);

    let (ok_trm_perm, trm_perm, err_trm_perm) =
        env.run_cli(&["tag", "rm", "cli-tag-2", "--permanent"]);
    assert!(ok_trm_perm, "tag rm perm failed: {err_trm_perm}");
    assert_eq!(trm_perm["ok"], true);
    assert_eq!(trm_perm["permanent"], true);

    let (ok_tls_final, tls_final, _) = env.run_cli(&["tag", "ls", "--include-deleted"]);
    assert!(ok_tls_final);
    assert_eq!(tls_final["count"], 1);

    let storage = Storage::open(env.db_path()).expect("open storage");
    let outbox = storage.peek_outbox(50, i64::MAX).expect("peek outbox");
    assert!(
        outbox
            .iter()
            .any(|m| m.entity_type == typica_model::SyncEntityType::Folder
                && m.entity_id.as_deref() == Some("cli-fld-proj")
                && m.op == SyncOp::Upsert)
    );
    assert!(
        outbox
            .iter()
            .any(|m| m.entity_type == typica_model::SyncEntityType::Folder
                && m.entity_id.as_deref() == Some("cli-fld-proj")
                && m.op == SyncOp::Delete
                && m.permanent)
    );
    assert!(
        outbox
            .iter()
            .any(|m| m.entity_type == typica_model::SyncEntityType::Tag
                && m.entity_id.as_deref() == Some("cli-tag-1")
                && m.op == SyncOp::Delete
                && !m.permanent)
    );
    assert!(
        outbox
            .iter()
            .any(|m| m.entity_type == typica_model::SyncEntityType::Tag
                && m.entity_id.as_deref() == Some("cli-tag-2")
                && m.op == SyncOp::Delete
                && m.permanent)
    );
}

#[test]
fn cli_auth_passkeys_change_password_and_session_token_guard_with_mock_server() {
    let env = TestEnv::new();
    let (url, state, _handle) = spawn_mock_server();
    {
        let mut guard = state.lock().expect("lock");
        guard.owner_password = Some("CurrentPass!123".to_string());
        guard.non_session_tokens.insert("pat_only_tok".to_string());
        guard.non_owner_tokens.insert("read_only_tok".to_string());
        guard.passkeys = vec![
            json!({
                "credential_id": "cred_simple_1",
                "device_name": "MacBook Touch ID",
                "transports": ["internal"],
                "created_at": 1700000000000_i64,
                "last_used_at": 1700000050000_i64
            }),
            json!({
                "credential_id": "pk/1+2=3?a=b#c d",
                "device_name": "YubiKey 5",
                "transports": ["usb", "nfc"],
                "created_at": 1700000010000_i64,
                "last_used_at": null
            }),
        ];
    }

    let (ok_empty_id, _, err_empty_id) =
        env.run_cli(&["auth", "passkeys", "revoke", "--id", "   "]);
    assert!(!ok_empty_id, "empty passkey id must fail");
    assert!(
        err_empty_id.to_lowercase().contains("id") || err_empty_id.to_lowercase().contains("empty"),
        "unexpected empty id error: {err_empty_id}"
    );

    let (ok_empty_pw, _, err_empty_pw) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "",
        "--new-password",
        "NewPass!1234",
    ]);
    assert!(!ok_empty_pw, "empty current-password must fail");
    assert!(
        err_empty_pw.contains("current-password") || err_empty_pw.to_lowercase().contains("empty"),
        "unexpected empty current-password error: {err_empty_pw}"
    );

    let (ok_short_pw, _, err_short_pw) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "CurrentPass!123",
        "--new-password",
        "short7",
    ]);
    assert!(!ok_short_pw, "short new-password must fail");
    assert!(
        err_short_pw.contains("8"),
        "unexpected short new-password error: {err_short_pw}"
    );

    assert!(
        state.lock().expect("lock").requests.is_empty(),
        "client-side validation failures must not send HTTP requests"
    );

    let (ok_login, _, err_login) = env.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--token",
        "session_owner_tok",
    ]);
    assert!(ok_login, "auth login failed: {err_login}");

    let (ok_list, list_res, err_list) = env.run_cli(&["auth", "passkeys", "list"]);
    assert!(ok_list, "passkeys list failed: {err_list}");
    assert_eq!(list_res["passkeys"].as_array().map(Vec::len), Some(2));
    assert_eq!(list_res["passkeys"][0]["credential_id"], "cred_simple_1");

    let (ok_list_403, _, err_list_403) =
        env.run_cli(&["--token", "read_only_tok", "auth", "passkeys", "list"]);
    assert!(!ok_list_403, "non-owner token passkeys list must fail");
    assert!(
        err_list_403.contains("403"),
        "expected 403 error, got: {err_list_403}"
    );

    let (ok_revoke_403, _, err_revoke_403) = env.run_cli(&[
        "--token",
        "pat_only_tok",
        "auth",
        "passkeys",
        "revoke",
        "--id",
        "cred_simple_1",
    ]);
    assert!(!ok_revoke_403, "PAT passkey revoke must fail with 403");
    assert!(
        err_revoke_403.contains("403") && err_revoke_403.to_lowercase().contains("owner session"),
        "expected 403 owner session error, got: {err_revoke_403}"
    );

    let (ok_revoke_enc, revoke_enc_res, err_revoke_enc) =
        env.run_cli(&["auth", "passkeys", "revoke", "--id", "pk/1+2=3?a=b#c d"]);
    assert!(
        ok_revoke_enc,
        "encoded passkey revoke failed: {err_revoke_enc}"
    );
    assert_eq!(revoke_enc_res["ok"], true);
    assert_eq!(revoke_enc_res["deleted"], true);
    assert_eq!(revoke_enc_res["credential_id"], "pk/1+2=3?a=b#c d");

    let (ok_revoke_404, _, err_revoke_404) =
        env.run_cli(&["auth", "passkeys", "revoke", "--id", "missing_pk"]);
    assert!(!ok_revoke_404, "missing passkey revoke must fail with 404");
    assert!(
        err_revoke_404.contains("404"),
        "expected 404 error, got: {err_revoke_404}"
    );

    let (ok_revoke_dots, _, err_revoke_dots) =
        env.run_cli(&["auth", "passkeys", "revoke", "--id", ".."]);
    assert!(!ok_revoke_dots, "dot-segment passkey id must be rejected");
    assert!(
        err_revoke_dots.contains("..") || err_revoke_dots.to_lowercase().contains("id"),
        "expected invalid id error for dot-segment id, got: {err_revoke_dots}"
    );

    let (ok_tok_403, _, err_tok_403) = env.run_cli(&[
        "--token",
        "pat_only_tok",
        "auth",
        "tokens",
        "create",
        "--name",
        "bad-session",
        "--token-type",
        "session",
    ]);
    assert!(!ok_tok_403, "session token create with PAT must fail");
    assert!(
        err_tok_403.contains("403") && err_tok_403.to_lowercase().contains("owner session"),
        "expected clear owner-session error, got: {err_tok_403}"
    );

    let (ok_tok_201, tok_201_res, err_tok_201) = env.run_cli(&[
        "auth",
        "tokens",
        "create",
        "--name",
        "owner-sess",
        "--token-type",
        "session",
        "--scope",
        "owner",
    ]);
    assert!(
        ok_tok_201,
        "session token create with session failed: {err_tok_201}"
    );
    assert_eq!(tok_201_res["token_type"], "session");

    let (ok_pw_403, _, err_pw_403) = env.run_cli(&[
        "--token",
        "pat_only_tok",
        "auth",
        "change-password",
        "--current-password",
        "CurrentPass!123",
        "--new-password",
        "NewPass!1234",
    ]);
    assert!(!ok_pw_403, "PAT change-password must fail with 403");
    assert!(
        err_pw_403.contains("403") && err_pw_403.to_lowercase().contains("owner session"),
        "expected 403 owner session error, got: {err_pw_403}"
    );

    let (ok_pw_401, _, err_pw_401) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "WrongPass!999",
        "--new-password",
        "NewPass!1234",
    ]);
    assert!(!ok_pw_401, "wrong current password must fail with 401");
    assert!(
        err_pw_401.contains("401"),
        "expected 401 error, got: {err_pw_401}"
    );

    let (ok_pw_default, pw_default_res, err_pw_default) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "CurrentPass!123",
        "--new-password",
        "RotatedPass!456",
    ]);
    assert!(
        ok_pw_default,
        "change-password default revoke failed: {err_pw_default}"
    );
    assert_eq!(pw_default_res["ok"], true);
    assert_eq!(pw_default_res["revoked_sessions"], 2);

    let (ok_pw_false, pw_false_res, err_pw_false) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "RotatedPass!456",
        "--new-password",
        "RotatedAgain!789",
        "--revoke-other-sessions",
        "false",
    ]);
    assert!(
        ok_pw_false,
        "change-password revoke=false failed: {err_pw_false}"
    );
    assert_eq!(pw_false_res["ok"], true);
    assert_eq!(pw_false_res["revoked_sessions"], 0);

    let (ok_pw_true, pw_true_res, err_pw_true) = env.run_cli(&[
        "auth",
        "change-password",
        "--current-password",
        "RotatedAgain!789",
        "--new-password",
        "RotatedFinal!000",
        "--revoke-other-sessions",
        "true",
    ]);
    assert!(
        ok_pw_true,
        "change-password revoke=true failed: {err_pw_true}"
    );
    assert_eq!(pw_true_res["ok"], true);
    assert_eq!(pw_true_res["revoked_sessions"], 2);

    let reqs = state.lock().expect("lock").requests.clone();
    assert!(
        reqs.iter().any(|(m, p, _)| {
            m == "DELETE" && p == "/v1/auth/passkeys/pk%2F1%2B2%3D3%3Fa%3Db%23c%20d"
        }),
        "expected percent-encoded DELETE path in requests: {reqs:?}"
    );
    assert!(
        !reqs
            .iter()
            .any(|(m, p, _)| m == "DELETE" && p == "/v1/auth/"),
        "dot-segment passkey id must never traverse to /v1/auth/: {reqs:?}"
    );
    let pw_bodies: Vec<Value> = reqs
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p == "/v1/auth/password")
        .filter_map(|(_, _, b)| serde_json::from_str::<Value>(b).ok())
        .collect();
    assert_eq!(pw_bodies.len(), 5);
    assert_eq!(pw_bodies[2]["revoke_other_sessions"], true);
    assert_eq!(pw_bodies[3]["revoke_other_sessions"], false);
    assert_eq!(pw_bodies[4]["revoke_other_sessions"], true);
}

#[test]
fn cli_delete_soft_and_permanent_and_rm_alias() {
    let env = TestEnv::new();

    let (ok1, _, err1) = env.run_cli(&[
        "new",
        "Item One",
        "--id",
        "cli-del-1",
        "--content",
        "body one",
    ]);
    assert!(ok1, "new 1 failed: {err1}");

    let (ok2, _, err2) = env.run_cli(&[
        "new",
        "Item Two",
        "--id",
        "cli-del-2",
        "--content",
        "body two",
    ]);
    assert!(ok2, "new 2 failed: {err2}");

    let (ok_soft, soft_res, err_soft) = env.run_cli(&["delete", "cli-del-1"]);
    assert!(ok_soft, "delete soft failed: {err_soft}");
    assert_eq!(
        soft_res,
        json!({
            "deleted": true,
            "id": "cli-del-1",
            "permanent": false
        })
    );

    let (ok_soft_again, _, _) = env.run_cli(&["delete", "cli-del-1"]);
    assert!(
        !ok_soft_again,
        "soft-deleting an already deleted item must fail"
    );

    let (ok_ls_active, ls_active, _) = env.run_cli(&["ls"]);
    assert!(ok_ls_active);
    assert_eq!(ls_active["total"], 1);
    assert_eq!(ls_active["items"][0]["id"], "cli-del-2");

    let (ok_ls_inc, ls_inc, _) = env.run_cli(&["ls", "--include-deleted"]);
    assert!(ok_ls_inc);
    assert_eq!(ls_inc["total"], 2);

    {
        let storage = Storage::open(env.db_path()).expect("open db");
        let item = storage
            .get_item("cli-del-1")
            .expect("get item")
            .expect("soft-deleted item remains in storage");
        assert!(item.deleted_at.is_some());
        assert_eq!(item.revision, 2);
        let revs = storage
            .list_item_revisions("cli-del-1")
            .expect("list revisions");
        assert_eq!(revs.len(), 2);
        let outbox = storage.peek_outbox(20, i64::MAX).expect("peek outbox");
        assert!(outbox.iter().any(|m| {
            m.entity_id.as_deref() == Some("cli-del-1")
                && m.op == SyncOp::Delete
                && m.base_revision == Some(1)
                && !m.permanent
        }));
    }

    let (ok_rm_perm, rm_perm_res, err_rm_perm) = env.run_cli(&["rm", "cli-del-1", "--permanent"]);
    assert!(ok_rm_perm, "rm --permanent failed: {err_rm_perm}");
    assert_eq!(
        rm_perm_res,
        json!({
            "deleted": true,
            "id": "cli-del-1",
            "permanent": true
        })
    );

    let (ok_rm_active, rm_active_res, err_rm_active) =
        env.run_cli(&["rm", "cli-del-2", "--permanent"]);
    assert!(
        ok_rm_active,
        "rm active --permanent failed: {err_rm_active}"
    );
    assert_eq!(
        rm_active_res,
        json!({
            "deleted": true,
            "id": "cli-del-2",
            "permanent": true
        })
    );

    let (ok_missing, _, _) = env.run_cli(&["delete", "missing-item-id"]);
    assert!(!ok_missing, "deleting missing item must fail");

    let storage = Storage::open(env.db_path()).expect("open db");
    assert!(storage.get_item("cli-del-1").expect("get 1").is_none());
    assert!(storage.get_item("cli-del-2").expect("get 2").is_none());
    let outbox = storage.peek_outbox(20, i64::MAX).expect("peek outbox");
    assert!(outbox.iter().any(|m| {
        m.entity_id.as_deref() == Some("cli-del-1")
            && m.op == SyncOp::Delete
            && m.base_revision == Some(2)
            && m.permanent
    }));
    assert!(outbox.iter().any(|m| {
        m.entity_id.as_deref() == Some("cli-del-2")
            && m.op == SyncOp::Delete
            && m.base_revision == Some(1)
            && m.permanent
    }));
}

#[test]
fn cli_revisions_and_restore_plaintext() {
    let env = TestEnv::new();

    let (ok_new, _, err_new) = env.run_cli(&[
        "new",
        "V1 Title",
        "--id",
        "cli-rev-plain",
        "--content",
        "V1 Body",
    ]);
    assert!(ok_new, "new failed: {err_new}");

    let (ok_e2, _, err_e2) = env.run_cli(&[
        "edit",
        "cli-rev-plain",
        "--title",
        "V2 Title",
        "--content",
        "V2 Body",
    ]);
    assert!(ok_e2, "edit 2 failed: {err_e2}");

    let (ok_e3, _, err_e3) = env.run_cli(&[
        "edit",
        "cli-rev-plain",
        "--title",
        "V3 Title",
        "--content",
        "V3 Body",
    ]);
    assert!(ok_e3, "edit 3 failed: {err_e3}");

    let (ok_revs, revs_res, err_revs) = env.run_cli(&["revisions", "cli-rev-plain"]);
    assert!(ok_revs, "revisions failed: {err_revs}");
    assert_eq!(revs_res["item_id"], "cli-rev-plain");
    let revs = revs_res["revisions"].as_array().expect("revisions array");
    assert_eq!(revs.len(), 3);
    assert_eq!(revs[0]["revision"], 3);
    assert_eq!(revs[0]["title"], "V3 Title");
    assert_eq!(revs[0]["content_inline"], "V3 Body");
    assert_eq!(revs[1]["revision"], 2);
    assert_eq!(revs[1]["title"], "V2 Title");
    assert_eq!(revs[2]["revision"], 1);
    assert_eq!(revs[2]["title"], "V1 Title");
    assert_eq!(revs[2]["content_inline"], "V1 Body");

    let (ok_rest, rest_res, err_rest) = env.run_cli(&["restore", "cli-rev-plain", "1"]);
    assert!(ok_rest, "restore 1 failed: {err_rest}");
    assert_eq!(rest_res["id"], "cli-rev-plain");
    assert_eq!(rest_res["revision"], 4);
    assert_eq!(rest_res["title"], "V1 Title");
    assert_eq!(rest_res["content_inline"], "V1 Body");
    assert_eq!(rest_res["deleted_at"], Value::Null);

    let (ok_get, get_res, err_get) = env.run_cli(&["get", "cli-rev-plain"]);
    assert!(ok_get, "get failed: {err_get}");
    assert_eq!(get_res["title"], "V1 Title");
    assert_eq!(get_res["content_inline"], "V1 Body");

    let (ok_revs_after, revs_after, _) = env.run_cli(&["revisions", "cli-rev-plain"]);
    assert!(ok_revs_after);
    let revs_arr = revs_after["revisions"].as_array().expect("revs");
    assert_eq!(revs_arr.len(), 4);
    assert_eq!(revs_arr[0]["revision"], 4);
    assert_eq!(revs_arr[0]["actor"], "owner");
    assert_eq!(revs_arr[0]["title"], "V1 Title");

    let (ok_del, _, err_del) = env.run_cli(&["delete", "cli-rev-plain"]);
    assert!(ok_del, "delete failed: {err_del}");

    let (ok_rest_del, rest_del_res, err_rest_del) = env.run_cli(&["restore", "cli-rev-plain", "2"]);
    assert!(ok_rest_del, "restore deleted failed: {err_rest_del}");
    assert_eq!(rest_del_res["revision"], 6);
    assert_eq!(rest_del_res["title"], "V2 Title");
    assert_eq!(rest_del_res["content_inline"], "V2 Body");
    assert_eq!(rest_del_res["deleted_at"], Value::Null);

    let (ok_bad_rev, _, _) = env.run_cli(&["restore", "cli-rev-plain", "999"]);
    assert!(!ok_bad_rev, "restoring nonexistent revision must fail");
    let (ok_missing, _, _) = env.run_cli(&["revisions", "nonexistent-id"]);
    assert!(!ok_missing, "revisions for missing item must fail");

    let storage = Storage::open(env.db_path()).expect("open db");
    let outbox = storage.peek_outbox(30, i64::MAX).expect("peek outbox");
    assert!(outbox.iter().any(|m| {
        m.entity_id.as_deref() == Some("cli-rev-plain")
            && m.op == SyncOp::Upsert
            && m.base_revision == Some(3)
    }));
    let restore_deleted_mut = outbox
        .iter()
        .find(|m| {
            m.entity_id.as_deref() == Some("cli-rev-plain")
                && m.op == SyncOp::Upsert
                && m.base_revision == Some(5)
        })
        .expect("restore deleted outbox mutation");
    assert_eq!(
        restore_deleted_mut
            .data
            .as_ref()
            .and_then(|d| d.get("deleted_at")),
        Some(&Value::Null),
        "restoring soft-deleted item must explicitly clear deleted_at"
    );
}

#[test]
fn cli_revisions_and_restore_e2ee() {
    let env = TestEnv::new();

    let (ok_setup, setup_json, err_setup) =
        env.run_cli(&["auth", "vault-setup", "--passphrase", "VaultPass!42"]);
    assert!(ok_setup, "vault-setup failed: {err_setup}");
    let recovery_key = setup_json["recovery_key_base32"]
        .as_str()
        .expect("recovery key")
        .to_string();

    let (ok_new, _, err_new) = env.run_cli(&[
        "new",
        "Secret V1",
        "--id",
        "cli-rev-e2ee",
        "--encrypt",
        "--content",
        "Top secret body v1",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_new, "new encrypted failed: {err_new}");

    let (ok_edit, _, err_edit) = env.run_cli(&[
        "edit",
        "cli-rev-e2ee",
        "--title",
        "Secret V2",
        "--content",
        "Top secret body v2",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_edit, "edit encrypted failed: {err_edit}");

    let (ok_locked_revs, _, err_locked_revs) = env.run_cli(&["revisions", "cli-rev-e2ee"]);
    assert!(
        !ok_locked_revs,
        "revisions on e2ee item without unlock must fail"
    );
    assert!(
        err_locked_revs.to_ascii_lowercase().contains("vault")
            || err_locked_revs.to_ascii_lowercase().contains("locked"),
        "expected vault locked error, got: {err_locked_revs}"
    );

    let (ok_flag_only, _, _) = env.run_cli(&["revisions", "cli-rev-e2ee", "--unlock-vault"]);
    assert!(
        !ok_flag_only,
        "revisions --unlock-vault without credentials must fail"
    );

    let (ok_wrong_pw, _, _) = env.run_cli(&[
        "revisions",
        "cli-rev-e2ee",
        "--unlock-vault",
        "--vault-passphrase",
        "WrongPass!99",
    ]);
    assert!(!ok_wrong_pw, "wrong passphrase must fail");

    let (ok_locked_restore, _, _) = env.run_cli(&["restore", "cli-rev-e2ee", "1"]);
    assert!(
        !ok_locked_restore,
        "restore on e2ee item without unlock must fail"
    );

    let (ok_wrong_restore, _, _) = env.run_cli(&[
        "restore",
        "cli-rev-e2ee",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "WrongPass!99",
    ]);
    assert!(!ok_wrong_restore, "restore with wrong passphrase must fail");

    let (ok_revs_pw, revs_pw, err_revs_pw) = env.run_cli(&[
        "revisions",
        "cli-rev-e2ee",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_revs_pw, "revisions unlocked failed: {err_revs_pw}");
    let revs = revs_pw["revisions"].as_array().expect("revisions array");
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[0]["revision"], 2);
    assert_eq!(revs[0]["title"], "Secret V2");
    assert_eq!(revs[0]["content_inline"], "Top secret body v2");
    assert_eq!(revs[1]["revision"], 1);
    assert_eq!(revs[1]["title"], "Secret V1");
    assert_eq!(revs[1]["content_inline"], "Top secret body v1");

    let (ok_revs_rk, revs_rk, err_revs_rk) = env.run_cli(&[
        "revisions",
        "cli-rev-e2ee",
        "--unlock-vault",
        "--recovery-key",
        &recovery_key,
    ]);
    assert!(ok_revs_rk, "revisions recovery key failed: {err_revs_rk}");
    assert_eq!(revs_rk["revisions"][1]["title"], "Secret V1");

    let (ok_rest_pw, rest_pw, err_rest_pw) = env.run_cli(&[
        "restore",
        "cli-rev-e2ee",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_rest_pw, "restore unlocked failed: {err_rest_pw}");
    assert_eq!(rest_pw["id"], "cli-rev-e2ee");
    assert_eq!(rest_pw["revision"], 3);
    assert_eq!(rest_pw["encryption_mode"], "e2ee_v1");
    assert_eq!(rest_pw["title"], "Secret V1");
    assert_eq!(rest_pw["content_inline"], "Top secret body v1");

    let (ok_get_pw, get_pw, err_get_pw) = env.run_cli(&[
        "get",
        "cli-rev-e2ee",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_get_pw, "get restored e2ee failed: {err_get_pw}");
    assert_eq!(get_pw["title"], "Secret V1");
    assert_eq!(get_pw["content_inline"], "Top secret body v1");

    {
        let storage = Storage::open(env.db_path()).expect("open db");
        let raw_item = storage
            .get_item("cli-rev-e2ee")
            .expect("get raw")
            .expect("exists");
        assert_eq!(raw_item.encryption_mode, EncryptionMode::E2eeV1);
        assert_eq!(raw_item.title, ENCRYPTED_TITLE_PLACEHOLDER);
        let raw_revs = storage
            .list_item_revisions("cli-rev-e2ee")
            .expect("list raw revs");
        assert_eq!(raw_revs.len(), 3);
        assert_eq!(raw_revs[0].revision, 3);
        assert_eq!(raw_revs[0].actor, "owner");
        assert_eq!(raw_revs[0].title, ENCRYPTED_TITLE_PLACEHOLDER);
        for rev in &raw_revs {
            let serialized = serde_json::to_string(rev).expect("serialize rev");
            assert!(!serialized.contains("Secret V1"));
            assert!(!serialized.contains("Top secret body v1"));
            assert!(!serialized.contains("Secret V2"));
            assert!(!serialized.contains("Top secret body v2"));
        }
        let outbox = storage.peek_outbox(20, i64::MAX).expect("peek outbox");
        let restore_mut = outbox
            .iter()
            .rfind(|m| m.entity_id.as_deref() == Some("cli-rev-e2ee"))
            .expect("restore outbox entry");
        assert_eq!(restore_mut.op, SyncOp::Upsert);
        assert_eq!(restore_mut.base_revision, Some(2));
        let mut_raw = serde_json::to_string(restore_mut).expect("serialize outbox");
        assert!(!mut_raw.contains("Secret V1"));
        assert!(!mut_raw.contains("Top secret body v1"));
    }

    let (ok_rest_rk, rest_rk, err_rest_rk) = env.run_cli(&[
        "restore",
        "cli-rev-e2ee",
        "2",
        "--unlock-vault",
        "--recovery-key",
        &recovery_key,
    ]);
    assert!(
        ok_rest_rk,
        "restore with recovery key failed: {err_rest_rk}"
    );
    assert_eq!(rest_rk["revision"], 4);
    assert_eq!(rest_rk["title"], "Secret V2");
    assert_eq!(rest_rk["content_inline"], "Top secret body v2");

    let (ok_vf, _, err_vf) =
        env.run_cli(&["folder", "new", "Vault", "--id", "cli-vault-fld", "--vault"]);
    assert!(ok_vf, "vault folder new failed: {err_vf}");
    let (ok_plain, _, err_plain) = env.run_cli(&[
        "new",
        "Plain Pre-Vault",
        "--id",
        "cli-rev-move-e2ee",
        "--content",
        "Plain body before vault",
    ]);
    assert!(ok_plain, "new plain failed: {err_plain}");
    let (ok_move, _, err_move) = env.run_cli(&[
        "edit",
        "cli-rev-move-e2ee",
        "--folder",
        "cli-vault-fld",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_move, "move into vault failed: {err_move}");
    let (ok_edit_v2, _, err_edit_v2) = env.run_cli(&[
        "edit",
        "cli-rev-move-e2ee",
        "--title",
        "Vault Title V2",
        "--content",
        "Vault body v2",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(ok_edit_v2, "edit in vault failed: {err_edit_v2}");
    let (ok_rest_plain_to_e2ee, rest_p2e, err_p2e) = env.run_cli(&[
        "restore",
        "cli-rev-move-e2ee",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(
        ok_rest_plain_to_e2ee,
        "restore plain rev inside vault failed: {err_p2e}"
    );
    assert_eq!(rest_p2e["encryption_mode"], "e2ee_v1");
    assert_eq!(rest_p2e["title"], "Plain Pre-Vault");
    assert_eq!(rest_p2e["content_inline"], "Plain body before vault");
    let storage = Storage::open(env.db_path()).expect("open db");
    let moved_raw = storage
        .get_item("cli-rev-move-e2ee")
        .expect("get moved")
        .expect("exists");
    assert_eq!(moved_raw.encryption_mode, EncryptionMode::E2eeV1);
    assert_eq!(moved_raw.title, ENCRYPTED_TITLE_PLACEHOLDER);

    let (ok_del_e2ee, _, err_del_e2ee) = env.run_cli(&["delete", "cli-rev-e2ee"]);
    assert!(ok_del_e2ee, "delete e2ee failed: {err_del_e2ee}");
    let (ok_rest_del_e2ee, rest_del_e2ee, err_rest_del_e2ee) = env.run_cli(&[
        "restore",
        "cli-rev-e2ee",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(
        ok_rest_del_e2ee,
        "restore deleted e2ee failed: {err_rest_del_e2ee}"
    );
    assert_eq!(rest_del_e2ee["deleted_at"], Value::Null);
    let outbox = storage.peek_outbox(30, i64::MAX).expect("peek outbox");
    let e2ee_del_restore = outbox
        .iter()
        .rfind(|m| m.entity_id.as_deref() == Some("cli-rev-e2ee") && m.op == SyncOp::Upsert)
        .expect("e2ee restore outbox");
    assert_eq!(
        e2ee_del_restore
            .data
            .as_ref()
            .and_then(|d| d.get("deleted_at")),
        Some(&Value::Null)
    );

    let (ok_del_v, _, err_del_v) = env.run_cli(&["delete", "cli-rev-move-e2ee"]);
    assert!(ok_del_v, "delete vault moved item failed: {err_del_v}");
    let (ok_rest_del_v, rest_del_v, err_rest_del_v) = env.run_cli(&[
        "restore",
        "cli-rev-move-e2ee",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "VaultPass!42",
    ]);
    assert!(
        ok_rest_del_v,
        "restore deleted plain rev in vault failed: {err_rest_del_v}"
    );
    assert_eq!(rest_del_v["deleted_at"], Value::Null);
    assert_eq!(rest_del_v["encryption_mode"], "e2ee_v1");
    let outbox_after_v = storage.peek_outbox(30, i64::MAX).expect("peek outbox");
    let vault_del_restore = outbox_after_v
        .iter()
        .rfind(|m| m.entity_id.as_deref() == Some("cli-rev-move-e2ee") && m.op == SyncOp::Upsert)
        .expect("vault restore outbox");
    assert_eq!(
        vault_del_restore
            .data
            .as_ref()
            .and_then(|d| d.get("deleted_at")),
        Some(&Value::Null)
    );
}

#[test]
fn cli_delete_sync_restore_sync_round_trip() {
    let env = TestEnv::new();
    let (url, state, _handle) = spawn_mock_server();
    state.lock().expect("lock").enforce_item_revision_conflict = true;

    let (ok_login, _, err_login) = env.run_cli(&[
        "auth",
        "login",
        "--server",
        &url,
        "--username",
        "owner",
        "--password",
        "secret123",
        "--device-name",
        "cli-roundtrip-test",
    ]);
    assert!(ok_login, "auth login failed: {err_login}");

    let (ok_vault, _, err_vault) = env.run_cli(&[
        "auth",
        "vault-setup",
        "--passphrase",
        "RoundTripPass!42",
        "--interactive-kdf",
        "--sync-remote",
    ]);
    assert!(ok_vault, "vault setup failed: {err_vault}");

    let (ok_plain, _, err_plain) = env.run_cli(&[
        "new",
        "RoundTrip Plain",
        "--id",
        "rt-plain-1",
        "--content",
        "Plain body v1",
    ]);
    assert!(ok_plain, "new plain failed: {err_plain}");

    let (ok_e2ee, _, err_e2ee) = env.run_cli(&[
        "new",
        "RoundTrip E2EE",
        "--id",
        "rt-e2ee-1",
        "--encrypt",
        "--content",
        "Secret body v1",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(ok_e2ee, "new e2ee failed: {err_e2ee}");

    let (ok_vf, _, err_vf) = env.run_cli(&[
        "folder",
        "new",
        "RT Vault",
        "--id",
        "rt-vault-fld",
        "--vault",
    ]);
    assert!(ok_vf, "vault folder new failed: {err_vf}");

    let (ok_vitem, _, err_vitem) = env.run_cli(&[
        "new",
        "RT Plain Pre-Vault",
        "--id",
        "rt-vault-plain-rev",
        "--content",
        "Pre-vault body",
    ]);
    assert!(ok_vitem, "new pre-vault failed: {err_vitem}");
    let (ok_vmove, _, err_vmove) = env.run_cli(&[
        "edit",
        "rt-vault-plain-rev",
        "--folder",
        "rt-vault-fld",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(ok_vmove, "move into vault failed: {err_vmove}");

    let (ok_sync1, sync1, err_sync1) = env.run_cli(&["sync"]);
    assert!(ok_sync1, "sync 1 failed: {err_sync1}");
    assert_eq!(sync1["pushed_conflicts"], 0);

    for id in ["rt-plain-1", "rt-e2ee-1", "rt-vault-plain-rev"] {
        let (ok_del, _, err_del) = env.run_cli(&["delete", id]);
        assert!(ok_del, "delete {id} failed: {err_del}");
    }

    let (ok_sync2, sync2, err_sync2) = env.run_cli(&["sync"]);
    assert!(ok_sync2, "sync 2 failed: {err_sync2}");
    assert_eq!(sync2["pushed_conflicts"], 0);
    {
        let guard = state.lock().expect("lock");
        for id in ["rt-plain-1", "rt-e2ee-1", "rt-vault-plain-rev"] {
            assert!(
                !guard.items[id]["deleted_at"].is_null(),
                "{id} must be soft-deleted on server before restore"
            );
        }
    }

    let (ok_r1, r1, err_r1) = env.run_cli(&["restore", "rt-plain-1", "1"]);
    assert!(ok_r1, "restore plain failed: {err_r1}");
    assert_eq!(r1["deleted_at"], Value::Null);

    let (ok_r2, r2, err_r2) = env.run_cli(&[
        "restore",
        "rt-e2ee-1",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(ok_r2, "restore e2ee failed: {err_r2}");
    assert_eq!(r2["deleted_at"], Value::Null);

    let (ok_r3, r3, err_r3) = env.run_cli(&[
        "restore",
        "rt-vault-plain-rev",
        "1",
        "--unlock-vault",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(ok_r3, "restore vault plain rev failed: {err_r3}");
    assert_eq!(r3["deleted_at"], Value::Null);

    let (ok_sync3, sync3, err_sync3) = env.run_cli(&["sync"]);
    assert!(ok_sync3, "sync 3 failed: {err_sync3}");
    assert_eq!(
        sync3["pushed_conflicts"], 0,
        "restore sync must not create conflict copies: {sync3}"
    );
    assert!(sync3["pushed_acked"].as_u64().unwrap_or(0) >= 3);

    {
        let guard = state.lock().expect("lock");
        for id in ["rt-plain-1", "rt-e2ee-1", "rt-vault-plain-rev"] {
            assert_eq!(
                guard.items[id]["deleted_at"],
                Value::Null,
                "{id} must be undeleted on server"
            );
            assert!(
                !guard
                    .items
                    .keys()
                    .any(|k| k.starts_with(&format!("{id}-conflict-"))),
                "server must not contain conflict copy for {id}: {:?}",
                guard.items.keys().collect::<Vec<_>>()
            );
        }
    }

    let (ok_get1, get1, err_get1) = env.run_cli(&["get", "rt-plain-1"]);
    assert!(ok_get1, "get plain after restore sync failed: {err_get1}");
    assert_eq!(get1["title"], "RoundTrip Plain");
    assert_eq!(get1["deleted_at"], Value::Null);

    let (ok_get2, get2, err_get2) = env.run_cli(&[
        "get",
        "rt-e2ee-1",
        "--unlock-vault",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(ok_get2, "get e2ee after restore sync failed: {err_get2}");
    assert_eq!(get2["title"], "RoundTrip E2EE");
    assert_eq!(get2["deleted_at"], Value::Null);

    let (ok_get3, get3, err_get3) = env.run_cli(&[
        "get",
        "rt-vault-plain-rev",
        "--unlock-vault",
        "--vault-passphrase",
        "RoundTripPass!42",
    ]);
    assert!(
        ok_get3,
        "get vault plain rev after restore sync failed: {err_get3}"
    );
    assert_eq!(get3["title"], "RT Plain Pre-Vault");
    assert_eq!(get3["deleted_at"], Value::Null);
}

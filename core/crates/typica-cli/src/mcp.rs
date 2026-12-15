use std::collections::HashSet;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use typica_crypto::VaultMasterKey;
use typica_model::{
    AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Item, ItemCreate, ItemLinkNeighbor,
    ItemPatch,
};
use typica_storage::{DateFilterField, ItemFilter, LocalSearchQuery, Storage, VaultSearchIndex};

use crate::config::{
    CliError, decrypt_item_fields, encrypt_item_fields, enqueue_item_delete, enqueue_item_upsert,
    into_decrypted_data, is_vault_folder, list_all_items, new_uuid, now_ms, parse_item_kind,
    resolve_or_create_tag_ids, sync_links_for_item, unlock_vault_context_in_scope,
};
use crate::query::{
    ContentEditSpec, DEFAULT_GET_MAX_CHARS, MAX_GET_MAX_CHARS, SliceRequest, apply_content_edit,
    slice_item, truncate_chars,
};

pub const PROTOCOL_VERSION: &str = "2025-03-26";
pub const SERVER_NAME: &str = "typica";
pub const SERVER_VERSION: &str = "0.1.0";
pub const MCP_ACTOR: &str = "mcp:stdio";

#[derive(Debug, Clone, Default)]
pub struct McpServerConfig {
    pub unlock_vault: bool,
    pub vault_passphrase: Option<String>,
    pub folder_scope: Option<String>,
}

struct McpState {
    storage: Storage,
    vmk: Option<VaultMasterKey>,
    vault_index: Option<VaultSearchIndex>,
    folder_scope: Option<String>,
}

fn resolve_allowed_folder_ids(
    storage: &Storage,
    folder_scope: Option<&str>,
) -> Result<Option<HashSet<String>>, CliError> {
    let Some(root_scope) = folder_scope else {
        return Ok(None);
    };
    let folders = storage.list_folders(None, false)?;
    let mut allowed = HashSet::new();
    allowed.insert(root_scope.to_string());
    let mut changed = true;
    while changed {
        changed = false;
        for f in &folders {
            if !allowed.contains(&f.id)
                && let Some(pid) = &f.parent_id
                && allowed.contains(pid)
            {
                allowed.insert(f.id.clone());
                changed = true;
            }
        }
    }
    Ok(Some(allowed))
}

fn decrypt_item_title_or_placeholder(
    state: &McpState,
    item: &Item,
    allowed: Option<&HashSet<String>>,
) -> String {
    match decrypt_item_fields(&state.storage, state.vmk.as_ref(), item, allowed) {
        Ok(d) => d.title,
        Err(_) if item.encryption_mode == EncryptionMode::E2eeV1 => {
            ENCRYPTED_TITLE_PLACEHOLDER.to_string()
        }
        Err(_) => item.title.clone(),
    }
}

impl McpState {
    fn new(storage: Storage, cfg: McpServerConfig) -> Result<Self, CliError> {
        let allowed = resolve_allowed_folder_ids(&storage, cfg.folder_scope.as_deref())?;
        let (vmk, vault_index) = if cfg.unlock_vault {
            let pass = cfg.vault_passphrase.as_deref().ok_or_else(|| {
                CliError::Auth(
                    "--unlock-vault requires --vault-passphrase, --vault-passphrase-file, or TYPICA_VAULT_PASSPHRASE"
                        .to_string(),
                )
            })?;
            let (k, idx) = unlock_vault_context_in_scope(&storage, pass, allowed.as_ref())?;
            (Some(k), Some(idx))
        } else {
            (None, None)
        };
        Ok(Self {
            storage,
            vmk,
            vault_index,
            folder_scope: cfg.folder_scope,
        })
    }

    fn allowed_folder_ids(&self) -> Result<Option<HashSet<String>>, CliError> {
        resolve_allowed_folder_ids(&self.storage, self.folder_scope.as_deref())
    }

    fn check_folder_scope(&self, folder_id: Option<&str>) -> Result<(), CliError> {
        let Some(allowed) = self.allowed_folder_ids()? else {
            return Ok(());
        };
        match folder_id {
            Some(fid) if allowed.contains(fid) => Ok(()),
            _ => Err(CliError::Auth(
                "item or folder is outside configured --folder-scope".to_string(),
            )),
        }
    }

    fn ensure_item_accessible(&self, item: &Item) -> Result<(), CliError> {
        self.check_folder_scope(item.folder_id.as_deref())?;
        if self.vmk.is_none()
            && (item.encryption_mode == EncryptionMode::E2eeV1
                || is_vault_folder(&self.storage, item.folder_id.as_deref())?)
        {
            return Err(CliError::VaultLocked(
                "vault is locked: E2EE item is isolated unless --unlock-vault is enabled"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn ensure_folder_accessible(&self, folder_id: Option<&str>) -> Result<(), CliError> {
        self.check_folder_scope(folder_id)?;
        if self.vmk.is_none() && is_vault_folder(&self.storage, folder_id)? {
            return Err(CliError::VaultLocked(
                "vault is locked: cannot read or write inside a vault folder".to_string(),
            ));
        }
        Ok(())
    }

    fn is_item_accessible_in_scope(
        &self,
        item_id: &str,
        folder_id: Option<&str>,
        encryption_mode: Option<EncryptionMode>,
        allowed: Option<&HashSet<String>>,
    ) -> Result<bool, CliError> {
        if let Some(allowed_set) = allowed
            && !folder_id.is_some_and(|fid| allowed_set.contains(fid))
        {
            return Ok(false);
        }
        if self.vmk.is_none() {
            if is_vault_folder(&self.storage, folder_id)? {
                return Ok(false);
            }
            let enc = match encryption_mode {
                Some(mode) => mode,
                None => match self.storage.get_item(item_id)? {
                    Some(item) => item.encryption_mode,
                    None => return Ok(false),
                },
            };
            if enc == EncryptionMode::E2eeV1 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn filter_accessible_links(
        &self,
        links: Vec<ItemLinkNeighbor>,
    ) -> Result<Vec<ItemLinkNeighbor>, CliError> {
        let allowed = self.allowed_folder_ids()?;
        let mut out = Vec::with_capacity(links.len());
        for link in links {
            if self.is_item_accessible_in_scope(
                &link.item.id,
                link.item.folder_id.as_deref(),
                None,
                allowed.as_ref(),
            )? {
                out.push(link);
            }
        }
        Ok(out)
    }
}

pub async fn run_stdio(storage: Storage, config: McpServerConfig) -> Result<(), CliError> {
    let mut state = McpState::new(storage, config)?;
    let stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut lines = stdin.lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_raw_line(&mut state, trimmed) {
            let encoded = serde_json::to_string(&response)?;
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_err(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn handle_raw_line(state: &mut McpState, line: &str) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_err(
                Value::Null,
                -32700,
                &format!("Parse error: {e}"),
            ));
        }
    };
    let Some(obj) = parsed.as_object() else {
        return Some(jsonrpc_err(
            Value::Null,
            -32600,
            "Invalid Request: expected JSON object",
        ));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return id.map(|req_id| jsonrpc_err(req_id, -32600, "Invalid Request: missing method"));
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    let req_id = id?;

    Some(match method {
        "initialize" => jsonrpc_ok(
            req_id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION
                }
            }),
        ),
        "ping" => jsonrpc_ok(req_id, json!({})),
        "tools/list" => jsonrpc_ok(req_id, json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tools_call(state, req_id, &params),
        "resources/list" => jsonrpc_ok(req_id, json!({ "resources": resource_definitions() })),
        "resources/templates/list" => jsonrpc_ok(
            req_id,
            json!({ "resourceTemplates": resource_template_definitions() }),
        ),
        "resources/read" => handle_resources_read(state, req_id, &params),
        _ => jsonrpc_err(req_id, -32601, &format!("Method not found: {method}")),
    })
}

fn handle_tools_call(state: &mut McpState, req_id: Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return jsonrpc_err(req_id, -32602, "Invalid params: missing tool name");
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match execute_tool(state, name, &args) {
        Ok(payload) => match serde_json::to_string_pretty(&payload) {
            Ok(text) => jsonrpc_ok(
                req_id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }),
            ),
            Err(e) => jsonrpc_err(req_id, -32603, &e.to_string()),
        },
        Err(ToolDispatchError::UnknownTool(t)) => {
            jsonrpc_err(req_id, -32601, &format!("Unknown tool: {t}"))
        }
        Err(ToolDispatchError::InvalidArgs(msg)) => jsonrpc_err(req_id, -32602, &msg),
        Err(ToolDispatchError::Exec(err)) => jsonrpc_ok(
            req_id,
            json!({
                "content": [{ "type": "text", "text": err.to_string() }],
                "isError": true
            }),
        ),
    }
}

enum ToolDispatchError {
    UnknownTool(String),
    InvalidArgs(String),
    Exec(CliError),
}

impl From<CliError> for ToolDispatchError {
    fn from(value: CliError) -> Self {
        Self::Exec(value)
    }
}

impl From<typica_storage::StorageError> for ToolDispatchError {
    fn from(value: typica_storage::StorageError) -> Self {
        Self::Exec(CliError::Storage(value))
    }
}

impl From<serde_json::Error> for ToolDispatchError {
    fn from(value: serde_json::Error) -> Self {
        Self::Exec(CliError::Json(value))
    }
}

fn req_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, CliError> {
    args.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| CliError::InvalidInput(format!("missing or invalid parameter: {field}")))
}

fn opt_str_list(args: &Value, field: &str) -> Vec<String> {
    args.get(field)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn execute_tool(
    state: &mut McpState,
    name: &str,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    match name {
        "search_items" => tool_search_items(state, args),
        "get_item" => tool_get_item(state, args),
        "read_item_slice" => tool_read_item_slice(state, args),
        "list_items" => tool_list_items(state, args),
        "list_folders" => tool_list_folders(state, args),
        "list_tags" => tool_list_tags(state, args),
        "create_item" => tool_create_item(state, args),
        "update_item" => tool_update_item(state, args),
        "delete_item" => tool_delete_item(state, args),
        "get_backlinks" => tool_get_backlinks(state, args),
        "list_revisions" => tool_list_revisions(state, args),
        "restore_revision" => tool_restore_revision(state, args),
        _ => Err(ToolDispatchError::UnknownTool(name.to_string())),
    }
}

fn tool_search_items(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let query = req_str(args, "query")?;
    let kind_filter = args
        .get("kind")
        .and_then(Value::as_str)
        .map(parse_item_kind)
        .transpose()?;
    let folder_id = args
        .get("folder_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(fid) = folder_id.as_deref() {
        state.check_folder_scope(Some(fid))?;
    }
    let tags = opt_str_list(args, "tags");
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .min(100) as usize;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let kinds = kind_filter.into_iter().collect();

    let res = state.storage.search_with_vault(
        &LocalSearchQuery {
            query: query.to_string(),
            kinds,
            folder_id,
            tags,
            date_field: DateFilterField::default(),
            date_from: None,
            date_to: None,
            limit,
            offset,
        },
        state.vault_index.as_ref(),
    )?;

    let allowed = state.allowed_folder_ids()?;
    let mut hits = Vec::new();
    for hit in res.results {
        if !state.is_item_accessible_in_scope(
            &hit.item_id,
            hit.folder_id.as_deref(),
            Some(hit.encryption_mode),
            allowed.as_ref(),
        )? {
            continue;
        }
        hits.push(json!({
            "item_id": hit.item_id,
            "title": hit.title,
            "kind": hit.kind,
            "folder_id": hit.folder_id,
            "snippet": hit.snippet,
            "score": hit.score,
            "from_vault": hit.encryption_mode == EncryptionMode::E2eeV1
        }));
    }

    Ok(json!({
        "query": res.query,
        "total": hits.len(),
        "results": hits
    }))
}

fn tool_get_item(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let detail = state
        .storage
        .get_item_detail(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&detail.item)?;

    let allowed = state.allowed_folder_ids()?;
    let dec = decrypt_item_fields(
        &state.storage,
        state.vmk.as_ref(),
        &detail.item,
        allowed.as_ref(),
    )?;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let max_chars = args
        .get("max_chars")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_GET_MAX_CHARS as u64)
        .min(MAX_GET_MAX_CHARS as u64) as usize;

    let (content_val, truncated, total_chars, next_offset) = match dec.content_inline.as_deref() {
        Some(text) => {
            let (slice, total, trunc, next) = truncate_chars(text, offset, max_chars);
            (Value::String(slice), trunc, total, next)
        }
        None => (Value::Null, false, 0, None),
    };

    let backlinks = state.filter_accessible_links(detail.backlinks)?;
    let outgoing_links = state.filter_accessible_links(detail.outgoing_links)?;

    Ok(json!({
        "id": detail.item.id,
        "title": dec.title,
        "kind": detail.item.kind,
        "mime_type": detail.item.mime_type,
        "folder_id": detail.item.folder_id,
        "tags": detail.tags,
        "backlinks": backlinks,
        "outgoing_links": outgoing_links,
        "content": content_val,
        "truncated": truncated,
        "total_chars": total_chars,
        "next_offset": next_offset,
        "blob_sha256": detail.item.blob_sha256,
        "encryption_mode": detail.item.encryption_mode,
        "pinned": detail.item.pinned,
        "revision": detail.item.revision,
        "created_at": detail.item.created_at,
        "updated_at": detail.item.updated_at
    }))
}

fn tool_read_item_slice(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let item = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&item)?;
    let allowed = state.allowed_folder_ids()?;
    let dec = decrypt_item_fields(&state.storage, state.vmk.as_ref(), &item, allowed.as_ref())?;

    let req = SliceRequest {
        jsonpath: args
            .get("jsonpath")
            .and_then(Value::as_str)
            .map(str::to_string),
        xpath: args
            .get("xpath")
            .and_then(Value::as_str)
            .map(str::to_string),
        lines: args
            .get("lines")
            .and_then(Value::as_str)
            .map(str::to_string),
        fields: args.get("fields").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        }),
        filter: args
            .get("filter")
            .and_then(Value::as_str)
            .map(str::to_string),
        max_chars: args
            .get("max_chars")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
    };
    Ok(slice_item(&item, dec.content_inline.as_deref(), &req)?)
}

fn tool_list_items(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let folder_id = args
        .get("folder_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(fid) = folder_id.as_deref() {
        state.check_folder_scope(Some(fid))?;
    }
    let kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(parse_item_kind)
        .transpose()?;
    let tag_filter = args.get("tag").and_then(Value::as_str);
    let pinned_only = args.get("pinned").and_then(Value::as_bool).unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .min(200) as usize;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

    let raw_items = list_all_items(
        &state.storage,
        ItemFilter {
            folder_id,
            kind,
            pinned: pinned_only.then_some(true),
            include_deleted: false,
            ..Default::default()
        },
    )?;

    let allowed = state.allowed_folder_ids()?;
    let mut visible = Vec::new();
    for item in raw_items {
        if !state.is_item_accessible_in_scope(
            &item.id,
            item.folder_id.as_deref(),
            Some(item.encryption_mode),
            allowed.as_ref(),
        )? {
            continue;
        }
        let detail = state.storage.get_item_detail(&item.id)?;
        if let Some(wanted_tag) = tag_filter
            && !detail
                .as_ref()
                .is_some_and(|d| d.tags.iter().any(|t| t.name == wanted_tag))
        {
            continue;
        }
        let title = decrypt_item_title_or_placeholder(state, &item, allowed.as_ref());
        let tags = detail.map(|d| d.tags).unwrap_or_default();
        visible.push(json!({
            "id": item.id,
            "title": title,
            "kind": item.kind,
            "folder_id": item.folder_id,
            "tags": tags,
            "pinned": item.pinned,
            "encryption_mode": item.encryption_mode,
            "revision": item.revision,
            "updated_at": item.updated_at
        }));
    }

    let total = visible.len();
    let sliced: Vec<Value> = visible.into_iter().skip(offset).take(limit).collect();
    Ok(json!({
        "total": total,
        "items": sliced
    }))
}

fn tool_list_folders(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let parent_id = args.get("parent_id").and_then(Value::as_str);
    let folders = state.storage.list_folders(parent_id, false)?;
    let allowed = state.allowed_folder_ids()?;
    let mut filtered = Vec::new();
    for f in folders {
        if state.vmk.is_none() && (f.is_vault || is_vault_folder(&state.storage, Some(&f.id))?) {
            continue;
        }
        if let Some(allowed_set) = &allowed
            && !allowed_set.contains(&f.id)
        {
            continue;
        }
        filtered.push(f);
    }
    Ok(json!({ "folders": filtered }))
}

fn tool_list_tags(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let query = args.get("query").and_then(Value::as_str);
    let tags = state.storage.list_tags(query, false)?;
    Ok(json!({ "tags": tags }))
}

fn tool_create_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let title = req_str(args, "title")?.to_string();
    let kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(parse_item_kind)
        .transpose()?
        .unwrap_or(typica_model::ItemKind::Markdown);
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_string);
    let folder_id = args
        .get("folder_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    if state.folder_scope.is_some() || folder_id.is_some() {
        state.ensure_folder_accessible(folder_id.as_deref())?;
    }
    let pinned = args.get("pinned").and_then(Value::as_bool);
    let tag_names = opt_str_list(args, "tags");

    if let Some(body) = content.as_deref() {
        if body.len() > typica_model::MAX_INLINE_CONTENT_BYTES {
            return Err(
                CliError::InvalidInput("content exceeds 256 KiB inline limit".to_string()).into(),
            );
        }
        if kind == typica_model::ItemKind::Json {
            let _ = typica_formats::validate_json(body).map_err(CliError::from)?;
        }
    }

    let ts = now_ms();
    let item_id = new_uuid()?;
    let tag_ids = resolve_or_create_tag_ids(&state.storage, &tag_names, ts)?;
    let encrypt_to_vault = is_vault_folder(&state.storage, folder_id.as_deref())?;

    let (stored_title, stored_content, encryption_mode, encryption_meta, stored_tag_names) =
        if encrypt_to_vault {
            let vmk = state
                .vmk
                .as_ref()
                .ok_or_else(|| CliError::VaultLocked("vault is locked".to_string()))?;
            let (ph, enc_content, meta) =
                encrypt_item_fields(vmk, &item_id, &title, content.as_deref())?;
            (
                Some(ph),
                enc_content,
                EncryptionMode::E2eeV1,
                Some(meta),
                None,
            )
        } else {
            (
                Some(title.clone()),
                content.clone(),
                EncryptionMode::None,
                None,
                if tag_names.is_empty() {
                    None
                } else {
                    Some(tag_names.clone())
                },
            )
        };

    let detail = state.storage.create_item(
        ItemCreate {
            id: Some(item_id.clone()),
            kind,
            title: stored_title,
            content_inline: stored_content,
            blob_sha256: None,
            mime_type: Some(kind.default_mime_type().to_string()),
            metadata: None,
            extracted_text: None,
            folder_id,
            encryption_mode,
            encryption_meta,
            ai_index_status: None,
            pinned,
            tags: stored_tag_names,
            tag_ids: if tag_ids.is_empty() {
                None
            } else {
                Some(tag_ids.clone())
            },
        },
        MCP_ACTOR,
        ts,
    )?;

    sync_links_for_item(&state.storage, &detail.item, None)?;
    if encrypt_to_vault && let Some(idx) = state.vault_index.as_mut() {
        idx.upsert_decrypted_item_with_tag_ids(
            &detail.item,
            &into_decrypted_data(title.clone(), content.clone()),
            &tag_names,
            &tag_ids,
        )?;
    }
    enqueue_item_upsert(&state.storage, &detail, None, ts)?;

    let reloaded = state.storage.get_item_detail(&item_id)?.unwrap_or(detail);
    Ok(json!({
        "id": reloaded.item.id,
        "title": title,
        "kind": reloaded.item.kind,
        "folder_id": reloaded.item.folder_id,
        "tags": reloaded.tags,
        "revision": reloaded.item.revision,
        "created_at": reloaded.item.created_at,
        "updated_at": reloaded.item.updated_at
    }))
}

fn tool_update_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let existing = state
        .storage
        .get_item_detail(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&existing.item)?;

    if let Some(base_rev) = args.get("base_revision").and_then(Value::as_u64)
        && base_rev != existing.item.revision
    {
        return Err(CliError::Conflict(format!(
            "revision conflict: expected {base_rev}, current is {}",
            existing.item.revision
        ))
        .into());
    }

    let allowed = state.allowed_folder_ids()?;
    let current_view = decrypt_item_fields(
        &state.storage,
        state.vmk.as_ref(),
        &existing.item,
        allowed.as_ref(),
    )?;
    let next_title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| current_view.title.clone());

    let replace_range = args.get("replace_range").and_then(|rr| {
        let old_text = rr.get("old_text").and_then(Value::as_str)?;
        let new_text = rr.get("new_text").and_then(Value::as_str)?;
        Some((old_text.to_string(), new_text.to_string()))
    });

    let edit_spec = ContentEditSpec {
        replace_content: args
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_string),
        append: args
            .get("append")
            .and_then(Value::as_str)
            .map(str::to_string),
        prepend: args
            .get("prepend")
            .and_then(Value::as_str)
            .map(str::to_string),
        replace_range,
        json_patch: args.get("json_patch").cloned(),
    };

    let current_body = current_view.content_inline.as_deref().unwrap_or("");
    let next_body_opt = apply_content_edit(existing.item.kind, current_body, &edit_spec)?;
    let next_plaintext_body = next_body_opt
        .clone()
        .or_else(|| current_view.content_inline.clone());

    let folder_patch = match args.get("folder_id") {
        None => None,
        Some(Value::Null) => {
            state.check_folder_scope(None)?;
            Some(None)
        }
        Some(Value::String(fid)) => {
            state.ensure_folder_accessible(Some(fid))?;
            Some(Some(fid.clone()))
        }
        Some(_) => {
            return Err(
                CliError::InvalidInput("folder_id must be string or null".to_string()).into(),
            );
        }
    };

    let effective_folder_id = match &folder_patch {
        None => existing.item.folder_id.as_deref(),
        Some(None) => None,
        Some(Some(fid)) => Some(fid.as_str()),
    };
    let dest_is_vault = is_vault_folder(&state.storage, effective_folder_id)?;
    let was_e2ee = existing.item.encryption_mode == EncryptionMode::E2eeV1;
    let should_be_e2ee = was_e2ee || dest_is_vault;

    if !was_e2ee && dest_is_vault && existing.item.blob_sha256.is_some() {
        return Err(CliError::InvalidInput(
            "cannot move unencrypted blob-backed item into a vault folder".to_string(),
        )
        .into());
    }

    let ts = now_ms();
    let next_tag_ids = if let Some(arr) = args.get("tags").and_then(Value::as_array) {
        let names: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        Some(resolve_or_create_tag_ids(&state.storage, &names, ts)?)
    } else {
        None
    };

    let (
        patch_title,
        patch_content,
        patch_enc_mode,
        patch_enc_meta,
        patch_ai_status,
        patch_extracted_text,
    ) = if should_be_e2ee {
        let vmk = state
            .vmk
            .as_ref()
            .ok_or_else(|| CliError::VaultLocked("vault is locked".to_string()))?;
        let (_, enc_content, meta) = encrypt_item_fields(
            vmk,
            &existing.item.id,
            &next_title,
            next_plaintext_body.as_deref(),
        )?;
        (
            Some(ENCRYPTED_TITLE_PLACEHOLDER.to_string()),
            Some(enc_content),
            if was_e2ee {
                None
            } else {
                Some(EncryptionMode::E2eeV1)
            },
            Some(Some(meta)),
            if was_e2ee {
                None
            } else {
                Some(AiIndexStatus::Disabled)
            },
            if was_e2ee { None } else { Some(None) },
        )
    } else {
        (
            args.get("title")
                .and_then(Value::as_str)
                .map(str::to_string),
            next_body_opt.map(Some),
            None,
            None,
            None,
            None,
        )
    };

    let patch = ItemPatch {
        kind: None,
        title: patch_title,
        content_inline: patch_content,
        blob_sha256: None,
        mime_type: None,
        metadata: None,
        extracted_text: patch_extracted_text,
        folder_id: folder_patch,
        encryption_mode: patch_enc_mode,
        encryption_meta: patch_enc_meta,
        ai_index_status: patch_ai_status,
        pinned: args.get("pinned").and_then(Value::as_bool),
        tags: None,
        tag_ids: next_tag_ids.clone(),
        base_revision: existing.item.revision,
    };

    let updated = state.storage.patch_item(item_id, patch, MCP_ACTOR, ts)?;
    sync_links_for_item(&state.storage, &updated.item, None)?;

    if should_be_e2ee && let Some(idx) = state.vault_index.as_mut() {
        let tag_id_refs: Vec<String> = updated.tags.iter().map(|t| t.id.clone()).collect();
        let tag_name_refs: Vec<String> = updated.tags.iter().map(|t| t.name.clone()).collect();
        idx.upsert_decrypted_item_with_tag_ids(
            &updated.item,
            &into_decrypted_data(next_title.clone(), next_plaintext_body.clone()),
            &tag_name_refs,
            &tag_id_refs,
        )?;
    }

    enqueue_item_upsert(&state.storage, &updated, Some(existing.item.revision), ts)?;

    Ok(json!({
        "id": updated.item.id,
        "title": next_title,
        "kind": updated.item.kind,
        "folder_id": updated.item.folder_id,
        "tags": updated.tags,
        "pinned": updated.item.pinned,
        "revision": updated.item.revision,
        "updated_at": updated.item.updated_at
    }))
}

fn tool_delete_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    if args.get("permanent").is_some() {
        return Err(ToolDispatchError::InvalidArgs(
            "permanent deletion is disallowed via MCP".to_string(),
        ));
    }
    let item_id = req_str(args, "item_id")?;
    let existing = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&existing)?;

    let ts = now_ms();
    state.storage.delete_item(item_id, false, MCP_ACTOR, ts)?;
    if let Some(idx) = state.vault_index.as_mut() {
        idx.remove_item(item_id)?;
    }
    enqueue_item_delete(&state.storage, item_id, existing.revision, false, ts)?;

    Ok(json!({
        "deleted": true,
        "item_id": item_id,
        "permanent": false
    }))
}

fn tool_get_backlinks(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let item = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&item)?;

    let backlinks = state.filter_accessible_links(state.storage.get_backlinks(item_id)?)?;
    let outgoing = state.filter_accessible_links(state.storage.get_outgoing_links(item_id)?)?;
    Ok(json!({
        "item_id": item_id,
        "backlinks": backlinks,
        "outgoing_links": outgoing
    }))
}

fn tool_list_revisions(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let item = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&item)?;

    let revisions = state.storage.list_item_revisions(item_id)?;
    Ok(json!({
        "item_id": item_id,
        "revisions": revisions
    }))
}

fn tool_restore_revision(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_str(args, "item_id")?;
    let revision = args
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::InvalidInput("missing revision number".to_string()))?;
    let existing = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&existing)?;
    let target_rev = state
        .storage
        .get_item_revision(item_id, revision)?
        .ok_or_else(|| {
            CliError::NotFound(format!("item revision not found: {item_id}@{revision}"))
        })?;
    let in_vault = is_vault_folder(&state.storage, existing.folder_id.as_deref())?;
    let needs_vault = existing.encryption_mode == EncryptionMode::E2eeV1
        || target_rev.encryption_mode == EncryptionMode::E2eeV1
        || in_vault;
    if needs_vault && state.vmk.is_none() {
        return Err(CliError::VaultLocked(
            "vault is locked: cannot restore E2EE or vault revision without --unlock-vault"
                .to_string(),
        )
        .into());
    }

    let ts = now_ms();
    let should_encrypt_plain_rev = (in_vault || existing.encryption_mode == EncryptionMode::E2eeV1)
        && target_rev.encryption_mode == EncryptionMode::None;
    if should_encrypt_plain_rev {
        if in_vault && target_rev.blob_sha256.is_some() {
            return Err(CliError::InvalidInput(
                "cannot restore unencrypted blob-backed revision inside a vault folder".to_string(),
            )
            .into());
        }
        let vmk = state
            .vmk
            .as_ref()
            .ok_or_else(|| CliError::VaultLocked("vault is locked".to_string()))?;
        let (ph, enc_content, meta) = encrypt_item_fields(
            vmk,
            item_id,
            &target_rev.title,
            target_rev.content_inline.as_deref(),
        )?;
        let restored = state.storage.patch_item(
            item_id,
            ItemPatch {
                base_revision: existing.revision,
                folder_id: None,
                kind: target_rev.kind,
                mime_type: target_rev.mime_type,
                title: Some(ph),
                content_inline: Some(enc_content),
                blob_sha256: Some(target_rev.blob_sha256),
                metadata: Some(target_rev.metadata),
                extracted_text: Some(None),
                encryption_mode: Some(EncryptionMode::E2eeV1),
                encryption_meta: Some(Some(meta)),
                ai_index_status: Some(AiIndexStatus::Disabled),
                pinned: None,
                tags: None,
                tag_ids: None,
            },
            MCP_ACTOR,
            ts,
        )?;
        sync_links_for_item(&state.storage, &restored.item, None)?;
        if let Some(idx) = state.vault_index.as_mut() {
            let tag_ids: Vec<String> = restored.tags.iter().map(|t| t.id.clone()).collect();
            let tag_names: Vec<String> = restored.tags.iter().map(|t| t.name.clone()).collect();
            idx.upsert_decrypted_item_with_tag_ids(
                &restored.item,
                &into_decrypted_data(target_rev.title.clone(), target_rev.content_inline.clone()),
                &tag_names,
                &tag_ids,
            )?;
        }
        enqueue_item_upsert(&state.storage, &restored, Some(existing.revision), ts)?;
        return Ok(json!({
            "id": restored.item.id,
            "title": target_rev.title,
            "revision": restored.item.revision,
            "restored_from_revision": revision,
            "updated_at": restored.item.updated_at
        }));
    }

    let allowed = state.allowed_folder_ids()?;
    if target_rev.encryption_mode == EncryptionMode::E2eeV1 {
        let mut candidate = existing.clone();
        candidate.title = target_rev.title.clone();
        candidate.content_inline = target_rev.content_inline.clone();
        candidate.encryption_mode = target_rev.encryption_mode;
        candidate.encryption_meta = target_rev.encryption_meta.clone();
        let _ = decrypt_item_fields(
            &state.storage,
            state.vmk.as_ref(),
            &candidate,
            allowed.as_ref(),
        )?;
    }

    let restored = state
        .storage
        .restore_item_revision(item_id, revision, MCP_ACTOR, ts)?;
    sync_links_for_item(&state.storage, &restored.item, None)?;
    let dec = decrypt_item_fields(
        &state.storage,
        state.vmk.as_ref(),
        &restored.item,
        allowed.as_ref(),
    )?;
    if restored.item.encryption_mode == EncryptionMode::E2eeV1
        && let Some(idx) = state.vault_index.as_mut()
    {
        let tag_ids: Vec<String> = restored.tags.iter().map(|t| t.id.clone()).collect();
        let tag_names: Vec<String> = restored.tags.iter().map(|t| t.name.clone()).collect();
        idx.upsert_decrypted_item_with_tag_ids(
            &restored.item,
            &into_decrypted_data(dec.title.clone(), dec.content_inline.clone()),
            &tag_names,
            &tag_ids,
        )?;
    }
    enqueue_item_upsert(&state.storage, &restored, Some(existing.revision), ts)?;

    Ok(json!({
        "id": restored.item.id,
        "title": dec.title,
        "revision": restored.item.revision,
        "restored_from_revision": revision,
        "updated_at": restored.item.updated_at
    }))
}

fn handle_resources_read(state: &McpState, req_id: Value, params: &Value) -> Value {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return jsonrpc_err(req_id, -32602, "Invalid params: missing uri");
    };

    if uri == "typica://recent" {
        match list_all_items(
            &state.storage,
            ItemFilter {
                include_deleted: false,
                ..Default::default()
            },
        ) {
            Ok(items) => {
                let allowed = match state.allowed_folder_ids() {
                    Ok(a) => a,
                    Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
                };
                let mut recent = Vec::new();
                for item in items {
                    match state.is_item_accessible_in_scope(
                        &item.id,
                        item.folder_id.as_deref(),
                        Some(item.encryption_mode),
                        allowed.as_ref(),
                    ) {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
                    }
                    let title = decrypt_item_title_or_placeholder(state, &item, allowed.as_ref());
                    recent.push(json!({
                        "id": item.id,
                        "title": title,
                        "kind": item.kind,
                        "folder_id": item.folder_id,
                        "revision": item.revision,
                        "updated_at": item.updated_at
                    }));
                    if recent.len() >= 25 {
                        break;
                    }
                }
                return jsonrpc_ok(
                    req_id,
                    json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": serde_json::to_string_pretty(&recent).unwrap_or_default()
                        }]
                    }),
                );
            }
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        }
    }

    if let Some(item_id) = uri.strip_prefix("typica://items/") {
        let Ok(Some(item)) = state.storage.get_item(item_id) else {
            return jsonrpc_err(req_id, -32602, &format!("Item not found: {item_id}"));
        };
        if let Err(e) = state.ensure_item_accessible(&item) {
            return jsonrpc_err(req_id, -32602, &e.to_string());
        }
        let allowed = match state.allowed_folder_ids() {
            Ok(a) => a,
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        };
        let dec = match decrypt_item_fields(
            &state.storage,
            state.vmk.as_ref(),
            &item,
            allowed.as_ref(),
        ) {
            Ok(d) => d,
            Err(e) => return jsonrpc_err(req_id, -32602, &e.to_string()),
        };
        let mime = if item.mime_type.is_empty() {
            item.kind.default_mime_type().to_string()
        } else {
            item.mime_type.clone()
        };
        return jsonrpc_ok(
            req_id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": mime,
                    "text": dec.content_inline.unwrap_or_default()
                }]
            }),
        );
    }

    if let Some(folder_raw) = uri.strip_prefix("typica://folders/") {
        let target_folder = if folder_raw == "root" {
            None
        } else {
            if let Err(e) = state.ensure_folder_accessible(Some(folder_raw)) {
                return jsonrpc_err(req_id, -32602, &e.to_string());
            }
            Some(folder_raw.to_string())
        };
        let allowed = match state.allowed_folder_ids() {
            Ok(a) => a,
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        };
        let items = match list_all_items(
            &state.storage,
            ItemFilter {
                folder_id: target_folder,
                include_deleted: false,
                ..Default::default()
            },
        ) {
            Ok(list) => list,
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        };
        let mut payload = Vec::new();
        for item in items {
            match state.is_item_accessible_in_scope(
                &item.id,
                item.folder_id.as_deref(),
                Some(item.encryption_mode),
                allowed.as_ref(),
            ) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
            }
            let title = decrypt_item_title_or_placeholder(state, &item, allowed.as_ref());
            payload.push(json!({
                "id": item.id,
                "title": title,
                "kind": item.kind,
                "folder_id": item.folder_id,
                "revision": item.revision,
                "updated_at": item.updated_at
            }));
        }
        return jsonrpc_ok(
            req_id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
                }]
            }),
        );
    }

    jsonrpc_err(req_id, -32602, &format!("Unknown resource URI: {uri}"))
}

pub fn resource_definitions() -> Vec<Value> {
    vec![json!({
        "uri": "typica://recent",
        "name": "Recent Items",
        "description": "Recent non-deleted items sorted by updated_at",
        "mimeType": "application/json"
    })]
}

pub fn resource_template_definitions() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "typica://items/{id}",
            "name": "Item",
            "description": "Canonical item content and metadata",
            "mimeType": "text/plain"
        }),
        json!({
            "uriTemplate": "typica://folders/{id}",
            "name": "Folder Items",
            "description": "Items in a folder (use \"root\" for root)",
            "mimeType": "application/json"
        }),
    ]
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "search_items",
            "description": "Search notes, files, bookmarks, and structured documents",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "minLength": 1 },
                    "mode": { "type": "string", "enum": ["hybrid", "fts", "semantic"], "default": "hybrid" },
                    "kind": { "type": "string", "enum": ["markdown", "plaintext", "link", "html", "json", "jsonl", "xml", "image", "audio", "video", "file"] },
                    "folder_id": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            }
        }),
        json!({
            "name": "get_item",
            "description": "Get an item's metadata and text content slice with truncation notice if large",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 },
                    "max_chars": { "type": "integer", "minimum": 256, "maximum": 65536, "default": 16000 }
                }
            }
        }),
        json!({
            "name": "read_item_slice",
            "description": "Read a targeted slice of a structured or large document (JSONPath, XML XPath, JSONL filter/fields/lines, or line range)",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" },
                    "jsonpath": { "type": "string" },
                    "xpath": { "type": "string" },
                    "lines": { "type": "string", "pattern": "^[0-9]*[:-]?[0-9]*$" },
                    "fields": { "type": "array", "items": { "type": "string" } },
                    "filter": { "type": "string" },
                    "max_chars": { "type": "integer", "minimum": 256, "maximum": 65536, "default": 16000 }
                }
            }
        }),
        json!({
            "name": "list_items",
            "description": "List items filtered by folder, kind, tag, or status",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": { "type": "string" },
                    "kind": { "type": "string" },
                    "tag": { "type": "string" },
                    "pinned": { "type": "boolean" },
                    "archived": { "type": "boolean" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "offset": { "type": "integer", "minimum": 0, "default": 0 }
                }
            }
        }),
        json!({
            "name": "list_folders",
            "description": "List folders in the workspace or within a parent folder",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "parent_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "list_tags",
            "description": "List tags in the workspace",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "create_item",
            "description": "Create a new note or structured item",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["title"],
                "properties": {
                    "title": { "type": "string" },
                    "kind": { "type": "string", "enum": ["markdown", "plaintext", "link", "html", "json", "jsonl", "xml"], "default": "markdown" },
                    "content": { "type": "string" },
                    "folder_id": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "pinned": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "update_item",
            "description": "Update an item by full replace, append, prepend, literal range replacement, or RFC 6902 JSON Patch",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" },
                    "title": { "type": "string" },
                    "content": { "type": "string" },
                    "append": { "type": "string" },
                    "prepend": { "type": "string" },
                    "replace_range": {
                        "type": "object",
                        "required": ["old_text", "new_text"],
                        "properties": {
                            "old_text": { "type": "string" },
                            "new_text": { "type": "string" }
                        }
                    },
                    "json_patch": { "type": "array" },
                    "folder_id": { "type": ["string", "null"] },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "pinned": { "type": "boolean" },
                    "archived": { "type": "boolean" },
                    "base_revision": { "type": "integer", "minimum": 1 }
                }
            }
        }),
        json!({
            "name": "delete_item",
            "description": "Soft-deletes a non-E2EE item (recoverable via UI/API; permanent deletion is disallowed via MCP).",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "get_backlinks",
            "description": "Get incoming backlinks and outgoing links for an item",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "list_revisions",
            "description": "List revision history snapshots for an item",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["item_id"],
                "properties": {
                    "item_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "restore_revision",
            "description": "Restore an item to a previous revision number",
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["item_id", "revision"],
                "properties": {
                    "item_id": { "type": "string" },
                    "revision": { "type": "integer", "minimum": 1 }
                }
            }
        }),
    ]
}

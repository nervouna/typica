use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::sync::OnceLock;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use typica_crypto::VaultMasterKey;
use typica_formats::{
    JsonPatchOp, JsonlFilter, JsonlQuery, XmlQueryMatch, apply_json_patch, evaluate_jsonpath,
    format_json, query_jsonl_stream, query_xml_nodes, validate_json,
};
use typica_model::{
    AiIndexStatus, ENCRYPTED_TITLE_PLACEHOLDER, EncryptionMode, Item, ItemCreate, ItemKind,
    ItemLinkNeighbor, ItemPatch, MAX_INLINE_CONTENT_BYTES,
};
use typica_storage::{DateFilterField, ItemFilter, LocalSearchQuery, Storage, VaultSearchIndex};

use crate::config::{
    CliError, decrypt_item_fields, encrypt_item_fields, enqueue_item_delete, enqueue_item_upsert,
    enqueue_item_upsert_clearing_deleted, into_decrypted_data, is_vault_folder, list_all_items,
    new_uuid, now_ms, parse_item_kind, resolve_or_create_tag_ids, sync_links_for_item,
    unlock_vault_context_with_credentials,
};
use crate::query::{DEFAULT_GET_MAX_CHARS, truncate_chars};

pub const PROTOCOL_VERSION: &str = "2025-03-26";
pub const SERVER_NAME: &str = "typica";
pub const SERVER_VERSION: &str = "0.1.0";
pub const MCP_ACTOR: &str = "mcp:stdio";

const DEFAULT_GET_LIMIT: usize = 16_384;
const MAX_GET_LIMIT: usize = 65_536;
const DEFAULT_SLICE_LIMIT: usize = 50;
const MAX_SLICE_LIMIT: usize = 500;

fn canonical_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../specs/mcp-schema.json"))
            .expect("valid canonical specs/mcp-schema.json")
    })
}

#[derive(Debug, Clone, Default)]
pub struct McpServerConfig {
    pub unlock_vault: bool,
    pub vault_passphrase: Option<String>,
    pub recovery_key: Option<String>,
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
            let (k, idx) = unlock_vault_context_with_credentials(
                &storage,
                cfg.vault_passphrase.as_deref(),
                cfg.recovery_key.as_deref(),
                allowed.as_ref(),
            )?;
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
    let schema = canonical_schema();

    Some(match method {
        "initialize" => jsonrpc_ok(
            req_id,
            json!({
                "protocolVersion": schema["protocolVersion"],
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": schema["serverInfo"]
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
    let Some(name) = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return jsonrpc_err(req_id, -32602, "Invalid params: missing tool name");
    };
    let args = match params.get("arguments") {
        None => json!({}),
        Some(v) => v.clone(),
    };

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
        Self::Exec(CliError::from(value))
    }
}

impl From<typica_formats::FormatError> for ToolDispatchError {
    fn from(value: typica_formats::FormatError) -> Self {
        Self::Exec(CliError::Format(value))
    }
}

impl From<serde_json::Error> for ToolDispatchError {
    fn from(value: serde_json::Error) -> Self {
        Self::Exec(CliError::Json(value))
    }
}

fn matches_json_type(value: &Value, expected: &str) -> bool {
    match expected {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

fn compare_json_bound(val: &Value, bound: &Value) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (val.as_i64(), bound.as_i64()) {
        return Some(a.cmp(&b));
    }
    if let (Some(a), Some(b)) = (val.as_u64(), bound.as_u64()) {
        return Some(a.cmp(&b));
    }
    val.as_f64()?.partial_cmp(&bound.as_f64()?)
}

fn validate_schema_node(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    if let Some(one_of) = schema.get("oneOf").and_then(Value::as_array) {
        let mut matched = false;
        for candidate in one_of {
            if validate_schema_node(candidate, value, path).is_ok() {
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(format!("invalid argument at {path}: did not match schema"));
        }
    }

    if let Some(enum_vals) = schema.get("enum").and_then(Value::as_array)
        && !enum_vals.iter().any(|candidate| candidate == value)
    {
        return Err(format!("invalid enum value at {path}"));
    }

    if let Some(type_val) = schema.get("type") {
        let type_ok = match type_val {
            Value::String(t) => matches_json_type(value, t),
            Value::Array(ts) => ts
                .iter()
                .filter_map(Value::as_str)
                .any(|t| matches_json_type(value, t)),
            _ => false,
        };
        if !type_ok {
            return Err(format!("invalid type at {path}"));
        }
    }

    if let Some(s) = value.as_str()
        && let Some(min_len) = schema.get("minLength").and_then(Value::as_u64)
        && (s.chars().count() as u64) < min_len
    {
        return Err(format!("string at {path} violates minLength {min_len}"));
    }

    if value.is_number() {
        if let Some(min_bound) = schema.get("minimum")
            && matches!(compare_json_bound(value, min_bound), Some(Ordering::Less))
        {
            return Err(format!("number at {path} is below minimum {min_bound}"));
        }
        if let Some(max_bound) = schema.get("maximum")
            && matches!(
                compare_json_bound(value, max_bound),
                Some(Ordering::Greater)
            )
        {
            return Err(format!("number at {path} exceeds maximum {max_bound}"));
        }
    }

    if let Some(arr) = value.as_array()
        && let Some(item_schema) = schema.get("items")
    {
        for (idx, el) in arr.iter().enumerate() {
            validate_schema_node(item_schema, el, &format!("{path}[{idx}]"))?;
        }
    }

    if let Some(obj) = value.as_object() {
        if let Some(req_arr) = schema.get("required").and_then(Value::as_array) {
            for req in req_arr.iter().filter_map(Value::as_str) {
                if !obj.contains_key(req) {
                    return Err(format!("missing required parameter '{req}' at {path}"));
                }
            }
        }
        let props = schema.get("properties").and_then(Value::as_object);
        if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
            for key in obj.keys() {
                if !props.is_some_and(|p| p.contains_key(key)) {
                    return Err(format!("unexpected parameter '{key}' at {path}"));
                }
            }
        }
        if let Some(props_map) = props {
            for (key, val) in obj {
                if let Some(prop_schema) = props_map.get(key) {
                    validate_schema_node(prop_schema, val, &format!("{path}.{key}"))?;
                }
            }
        }
    }

    Ok(())
}

fn validate_tool_args(tool_name: &str, args: &Value) -> Result<(), ToolDispatchError> {
    let tools = canonical_schema()["tools"]
        .as_array()
        .ok_or_else(|| ToolDispatchError::UnknownTool(tool_name.to_string()))?;
    let Some(tool_spec) = tools
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some(tool_name))
    else {
        return Err(ToolDispatchError::UnknownTool(tool_name.to_string()));
    };
    let input_schema = &tool_spec["inputSchema"];
    validate_schema_node(input_schema, args, "arguments").map_err(ToolDispatchError::InvalidArgs)
}

fn req_nonempty_str<'a>(args: &'a Value, field: &str) -> Result<&'a str, ToolDispatchError> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolDispatchError::InvalidArgs(format!("missing or empty parameter: {field}"))
        })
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

fn opt_str_list_option(args: &Value, field: &str) -> Option<Vec<String>> {
    args.get(field).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let year = y - if m <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_tz_offset_ms(tz: &str) -> Option<i64> {
    let sign: i64 = if tz.starts_with('-') {
        -1
    } else if tz.starts_with('+') {
        1
    } else {
        return None;
    };
    let rest = &tz[1..];
    let (h_str, m_str) = if let Some((h, m)) = rest.split_once(':') {
        if m.contains(':') {
            return None;
        }
        (h, m)
    } else if rest.len() == 4 {
        (&rest[..2], &rest[2..])
    } else if rest.len() == 2 {
        (rest, "0")
    } else {
        return None;
    };
    if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = h_str.parse().ok()?;
    let m: i64 = m_str.parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some(sign * (h * 3600 + m * 60) * 1000)
}

fn parse_fractional_ms(frac: &str) -> Option<i64> {
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let bytes = frac.as_bytes();
    let d0 = (bytes[0] - b'0') as i64;
    let d1 = bytes.get(1).map_or(0, |b| (b - b'0') as i64);
    let d2 = bytes.get(2).map_or(0, |b| (b - b'0') as i64);
    Some(d0 * 100 + d1 * 10 + d2)
}

fn parse_iso_timestamp_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(num) = trimmed.parse::<i64>() {
        return Some(num);
    }
    let (date_part, time_part) = match trimmed.split_once(['T', 't']) {
        Some((d, t)) => (d, Some(t)),
        None => (
            trimmed
                .strip_suffix('Z')
                .or_else(|| trimmed.strip_suffix('z'))
                .unwrap_or(trimmed),
            None,
        ),
    };
    let mut date_parts = date_part.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, min, sec, ms, tz_offset_ms) = if let Some(tp) = time_part {
        let (time_body, tz_offset_ms) =
            if let Some(stripped) = tp.strip_suffix('Z').or_else(|| tp.strip_suffix('z')) {
                (stripped, 0)
            } else if let Some(pos) = tp.find(['+', '-']) {
                let (body, tz) = tp.split_at(pos);
                (body, parse_tz_offset_ms(tz)?)
            } else {
                (tp, 0)
            };
        let (hms_body, frac_part) = match time_body.split_once('.') {
            Some((hms, frac)) => (hms, Some(frac)),
            None => (time_body, None),
        };
        let mut tparts = hms_body.split(':');
        let h: i64 = tparts.next()?.parse().ok()?;
        let mi: i64 = tparts.next()?.parse().ok()?;
        let s: i64 = match tparts.next() {
            Some(sec_str) => sec_str.parse().ok()?,
            None => {
                if frac_part.is_some() {
                    return None;
                }
                0
            }
        };
        if tparts.next().is_some()
            || !(0..=23).contains(&h)
            || !(0..=59).contains(&mi)
            || !(0..=59).contains(&s)
        {
            return None;
        }
        let ms = match frac_part {
            Some(frac) => parse_fractional_ms(frac)?,
            None => 0,
        };
        (h, mi, s, ms, tz_offset_ms)
    } else {
        (0, 0, 0, 0, 0)
    };
    let days = days_from_civil(year, month, day);
    Some(((days * 86_400) + (hour * 3600) + (min * 60) + sec) * 1000 + ms - tz_offset_ms)
}

fn parse_date_bound(val: Option<&Value>, label: &str) -> Result<Option<i64>, ToolDispatchError> {
    let Some(v) = val else {
        return Ok(None);
    };
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(n) = v.as_u64() {
        let converted = i64::try_from(n)
            .map_err(|_| ToolDispatchError::InvalidArgs(format!("invalid date_range.{label}")))?;
        return Ok(Some(converted));
    }
    if let Some(f) = v.as_f64() {
        if !f.is_finite() {
            return Err(ToolDispatchError::InvalidArgs(format!(
                "invalid date_range.{label}"
            )));
        }
        return Ok(Some(f as i64));
    }
    if let Some(s) = v.as_str() {
        let parsed = parse_iso_timestamp_ms(s)
            .ok_or_else(|| ToolDispatchError::InvalidArgs(format!("invalid date_range.{label}")))?;
        return Ok(Some(parsed));
    }
    Err(ToolDispatchError::InvalidArgs(format!(
        "invalid date_range.{label}"
    )))
}

fn execute_tool(
    state: &mut McpState,
    name: &str,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    validate_tool_args(name, args)?;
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
    let query = req_nonempty_str(args, "query")?;
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("hybrid");
    let mut kinds = Vec::new();
    match args.get("kind") {
        Some(Value::String(k)) => kinds.push(parse_item_kind(k)?),
        Some(Value::Array(arr)) => {
            for item_kind_val in arr {
                if let Some(k) = item_kind_val.as_str() {
                    let parsed = parse_item_kind(k)?;
                    if !kinds.contains(&parsed) {
                        kinds.push(parsed);
                    }
                }
            }
        }
        _ => {}
    }

    let folder_id = args
        .get("folder_id")
        .or_else(|| args.get("folder"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(fid) = folder_id.as_deref() {
        state.check_folder_scope(Some(fid))?;
    }

    let tags = opt_str_list(args, "tags");
    let (date_field, date_from, date_to) = if let Some(dr) = args.get("date_range") {
        let df = match dr.get("field").and_then(Value::as_str) {
            Some("created_at") => DateFilterField::CreatedAt,
            _ => DateFilterField::UpdatedAt,
        };
        let from = parse_date_bound(dr.get("from"), "from")?;
        let to = parse_date_bound(dr.get("to"), "to")?;
        if let (Some(f), Some(t)) = (from, to)
            && f > t
        {
            return Err(ToolDispatchError::InvalidArgs(
                "date_range.from must be <= date_range.to".to_string(),
            ));
        }
        (df, from, to)
    } else {
        (DateFilterField::default(), None, None)
    };

    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 100) as usize;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

    let allowed = state.allowed_folder_ids()?;
    let fetch_all_for_scope = allowed.is_some() && folder_id.is_none();
    let res = state.storage.search_with_vault(
        &LocalSearchQuery {
            query: query.to_string(),
            kinds,
            folder_id,
            tags,
            date_field,
            date_from,
            date_to,
            limit: if fetch_all_for_scope {
                (limit + offset).max(200)
            } else {
                limit
            },
            offset: if fetch_all_for_scope { 0 } else { offset },
        },
        state.vault_index.as_ref(),
    )?;

    let mut accessible_hits = Vec::new();
    for hit in res.results {
        if !state.is_item_accessible_in_scope(
            &hit.item_id,
            hit.folder_id.as_deref(),
            Some(hit.encryption_mode),
            allowed.as_ref(),
        )? {
            continue;
        }
        accessible_hits.push(json!({
            "item_id": hit.item_id,
            "title": hit.title,
            "kind": hit.kind,
            "mime_type": hit.mime_type,
            "folder_id": hit.folder_id,
            "snippet": hit.snippet,
            "score": hit.score,
            "tags": hit.tags,
            "from_vault": hit.encryption_mode == EncryptionMode::E2eeV1,
            "created_at": hit.created_at,
            "updated_at": hit.updated_at
        }));
    }

    let (total, hits) = if fetch_all_for_scope {
        let total = accessible_hits.len();
        let paged = accessible_hits
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        (total, paged)
    } else {
        (accessible_hits.len(), accessible_hits)
    };

    Ok(json!({
        "query": res.query,
        "mode_requested": mode,
        "mode_used": "fts5_only",
        "degraded": false,
        "total": total,
        "limit": limit,
        "offset": offset,
        "results": hits
    }))
}

fn tool_get_item(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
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
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_GET_LIMIT as u64)
        .clamp(1, MAX_GET_LIMIT as u64) as usize;

    let (content_val, total_chars, truncated, next_offset, hint) = match dec
        .content_inline
        .as_deref()
    {
        Some(text) => {
            let (slice, total, trunc_tail, next) = truncate_chars(text, offset, limit);
            let trunc = trunc_tail || (offset > 0 && total > 0);
            let hint_val = next.map(|n| {
                    Value::String(format!(
                        "Content truncated ({offset}-{n} of {total} chars). Call get_item with offset={n} or use read_item_slice."
                    ))
                });
            (
                Value::String(slice),
                total,
                trunc,
                next,
                hint_val.unwrap_or(Value::Null),
            )
        }
        None => (Value::Null, 0, false, None, Value::Null),
    };

    let backlinks = state.filter_accessible_links(detail.backlinks)?;
    let outgoing_links = state.filter_accessible_links(detail.outgoing_links)?;
    let tag_names: Vec<String> = detail.tags.into_iter().map(|t| t.name).collect();
    let blob_url = detail
        .item
        .blob_sha256
        .as_ref()
        .map(|h| format!("/v1/blobs/{h}"));

    Ok(json!({
        "id": detail.item.id,
        "folder_id": detail.item.folder_id,
        "kind": detail.item.kind,
        "mime_type": detail.item.mime_type,
        "title": dec.title,
        "content_inline": content_val,
        "extracted_text": detail.item.extracted_text,
        "blob_sha256": detail.item.blob_sha256,
        "blob_url": blob_url,
        "byte_size": detail.item.byte_size,
        "metadata": detail.item.metadata,
        "tags": tag_names,
        "backlinks": backlinks,
        "outgoing_links": outgoing_links,
        "ai_index_status": detail.item.ai_index_status,
        "encryption_mode": detail.item.encryption_mode,
        "pinned": detail.item.pinned,
        "revision": detail.item.revision,
        "created_at": detail.item.created_at,
        "updated_at": detail.item.updated_at,
        "offset": offset,
        "limit": limit,
        "total_chars": total_chars,
        "truncated": truncated,
        "next_offset": next_offset,
        "hint": hint
    }))
}

fn tool_read_item_slice(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
    let item = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&item)?;
    let allowed = state.allowed_folder_ids()?;
    let dec = decrypt_item_fields(&state.storage, state.vmk.as_ref(), &item, allowed.as_ref())?;

    let raw = dec
        .content_inline
        .as_deref()
        .ok_or_else(|| CliError::InvalidInput("item has no inline text content".to_string()))?;

    let explicit_mode = args.get("mode").and_then(Value::as_str);
    let xpath = args
        .get("xpath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let jsonpath = args
        .get("jsonpath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let start_line = args
        .get("start_line")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let end_line = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let max_lines = args
        .get("max_lines")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let fields = opt_str_list_option(args, "fields");
    let has_jsonl_params =
        fields.is_some() || args.get("filters").is_some() || args.get("where").is_some();
    let has_line_params = start_line.is_some() || end_line.is_some() || max_lines.is_some();

    let effective_mode = match explicit_mode {
        Some(m) => m,
        None if xpath.is_some() => "xml",
        None if jsonpath.is_some() => "jsonpath",
        None if has_line_params => "lines",
        None if has_jsonl_params || item.kind == ItemKind::Jsonl => "jsonl",
        None => "lines",
    };

    match effective_mode {
        "xml" => {
            let xp = xpath.unwrap_or("/*");
            let nodes = query_xml_nodes(raw, xp)?;
            let matches: Vec<Value> = nodes
                .into_iter()
                .map(|m| match m {
                    XmlQueryMatch::Text(s) => Value::String(s),
                    XmlQueryMatch::Node(n) => json!({
                        "tag": n.tag,
                        "attributes": n.attributes,
                        "text": n.text,
                        "children_count": n.children_count
                    }),
                })
                .collect();
            let count = matches.len();
            Ok(json!({
                "item_id": item.id,
                "kind": item.kind,
                "mode": "xml",
                "xpath": xp,
                "matches": matches,
                "count": count
            }))
        }
        "jsonpath" => {
            let jp = jsonpath.unwrap_or("$");
            let doc = validate_json(raw)?;
            let matches = evaluate_jsonpath(&doc, jp)?;
            let total_matches = matches.len();
            let serialized = serde_json::to_string(&matches)?;
            let (out_matches, truncated, hint) = if serialized.chars().count()
                > DEFAULT_GET_MAX_CHARS
            {
                let mut acc = Vec::new();
                let mut used = 2usize;
                for m in matches {
                    let s = serde_json::to_string(&m)?;
                    let s_chars = s.chars().count();
                    let sep = if acc.is_empty() { 0 } else { 1 };
                    if used + sep + s_chars > DEFAULT_GET_MAX_CHARS {
                        break;
                    }
                    used += sep + s_chars;
                    acc.push(m);
                }
                let returned = acc.len();
                let hint_msg = if returned == 0 {
                    format!(
                        "JSONPath match exceeds {DEFAULT_GET_MAX_CHARS} chars (0 of {total_matches} matches returned). Narrow jsonpath, use mode='lines', or call get_item(offset=0)."
                    )
                } else {
                    format!(
                        "JSONPath output truncated at {DEFAULT_GET_MAX_CHARS} chars ({returned} of {total_matches} matches returned). Narrow jsonpath or use mode='lines'."
                    )
                };
                (acc, true, Some(hint_msg))
            } else {
                (matches, false, None)
            };
            let count = out_matches.len();
            Ok(json!({
                "item_id": item.id,
                "kind": item.kind,
                "mode": "jsonpath",
                "jsonpath": jp,
                "matches": out_matches,
                "count": count,
                "total_matches": total_matches,
                "truncated": truncated,
                "hint": hint
            }))
        }
        "jsonl" => {
            let filters: Vec<JsonlFilter> = match args.get("filters") {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|el| serde_json::from_value(el.clone()))
                    .collect::<Result<Vec<_>, _>>()?,
                _ => Vec::new(),
            };
            let mut where_eq = BTreeMap::new();
            if let Some(Value::Object(map)) = args.get("where") {
                for (k, v) in map {
                    where_eq.insert(k.clone(), v.clone());
                }
            }
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SLICE_LIMIT as u64)
                .clamp(1, MAX_SLICE_LIMIT as u64) as usize;
            let query = JsonlQuery {
                fields,
                filters,
                where_eq,
                offset,
                limit,
            };
            let page = query_jsonl_stream(Cursor::new(raw.as_bytes()), &query)?;
            Ok(json!({
                "item_id": item.id,
                "kind": item.kind,
                "mode": "jsonl",
                "total_rows": page.total_rows,
                "matched_rows": page.matched_rows,
                "offset": page.offset,
                "limit": page.limit,
                "rows": page.rows
            }))
        }
        _ => {
            let all_lines: Vec<&str> = if raw.is_empty() {
                Vec::new()
            } else {
                raw.split('\n')
                    .map(|l| l.strip_suffix('\r').unwrap_or(l))
                    .collect()
            };
            let total_lines = all_lines.len();
            let start = start_line.unwrap_or(1);
            if let Some(e) = end_line
                && e < start
            {
                return Err(ToolDispatchError::InvalidArgs(
                    "end_line must be greater than or equal to start_line".to_string(),
                ));
            }
            let effective_max_lines = match (end_line, max_lines) {
                (None, None) => Some(DEFAULT_SLICE_LIMIT),
                (_, Some(m)) => Some(m.clamp(1, MAX_SLICE_LIMIT)),
                (Some(_), None) => None,
            };
            let mut end = end_line.unwrap_or(total_lines);
            if end_line.is_none()
                && let Some(m) = effective_max_lines
            {
                end = total_lines.min(start.saturating_add(m).saturating_sub(1));
            }
            if let Some(m) = effective_max_lines
                && end >= start
                && end - start + 1 > m
            {
                end = start.saturating_add(m).saturating_sub(1);
            }
            let mut clamped_end = end.min(total_lines);
            let mut sliced: Vec<String> = Vec::new();
            let mut char_truncated = false;
            let mut truncated_line_chars: Option<usize> = None;
            if total_lines > 0 && start <= total_lines && clamped_end >= start {
                let mut used_chars = 0usize;
                let mut included = 0usize;
                for line in &all_lines[(start - 1)..clamped_end] {
                    let line_chars = line.chars().count();
                    let sep_chars = if included == 0 { 0 } else { 1 };
                    if included > 0 && used_chars + sep_chars + line_chars > DEFAULT_GET_MAX_CHARS {
                        char_truncated = true;
                        break;
                    }
                    if included == 0 && line_chars > DEFAULT_GET_MAX_CHARS {
                        let (prefix, _, _, _) = truncate_chars(line, 0, DEFAULT_GET_MAX_CHARS);
                        sliced.push(prefix);
                        included = 1;
                        char_truncated = true;
                        truncated_line_chars = Some(line_chars);
                        break;
                    }
                    sliced.push((*line).to_string());
                    used_chars += sep_chars + line_chars;
                    included += 1;
                }
                clamped_end = start + included - 1;
            }
            let text = sliced.join("\n");
            let has_more_lines = clamped_end < total_lines;
            let truncated = char_truncated || has_more_lines;
            let (next_line, next_offset, hint) = if let Some(line_chars) = truncated_line_chars {
                let line_start_offset: usize = raw
                    .split('\n')
                    .take(start - 1)
                    .map(|l| l.chars().count() + 1)
                    .sum();
                let continue_offset = line_start_offset + DEFAULT_GET_MAX_CHARS;
                let msg = if has_more_lines {
                    format!(
                        "Line {start} truncated ({DEFAULT_GET_MAX_CHARS} of {line_chars} chars). Call get_item(offset={continue_offset}) to read the remainder of this line, or read_item_slice(start_line={}) for subsequent lines.",
                        clamped_end + 1
                    )
                } else {
                    format!(
                        "Line {start} truncated ({DEFAULT_GET_MAX_CHARS} of {line_chars} chars). Call get_item(offset={continue_offset}) to read the remainder of this line."
                    )
                };
                (None, Some(continue_offset), Some(msg))
            } else {
                (has_more_lines.then_some(clamped_end + 1), None, None)
            };
            Ok(json!({
                "item_id": item.id,
                "kind": item.kind,
                "mode": "lines",
                "total_lines": total_lines,
                "start_line": start,
                "end_line": clamped_end,
                "lines": sliced,
                "text": text,
                "truncated": truncated,
                "next_line": next_line,
                "next_offset": next_offset,
                "hint": hint
            }))
        }
    }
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
    let pinned_only = args.get("pinned").and_then(Value::as_bool);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

    let raw_items = list_all_items(
        &state.storage,
        ItemFilter {
            folder_id,
            kind,
            pinned: pinned_only,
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
        let tag_names: Vec<String> = detail
            .map(|d| d.tags.into_iter().map(|t| t.name).collect())
            .unwrap_or_default();
        visible.push(json!({
            "id": item.id,
            "folder_id": item.folder_id,
            "kind": item.kind,
            "mime_type": item.mime_type,
            "title": title,
            "byte_size": item.byte_size,
            "tags": tag_names,
            "ai_index_status": item.ai_index_status,
            "pinned": item.pinned,
            "encryption_mode": item.encryption_mode,
            "revision": item.revision,
            "created_at": item.created_at,
            "updated_at": item.updated_at
        }));
    }

    let total = visible.len();
    let sliced: Vec<Value> = visible.into_iter().skip(offset).take(limit).collect();
    Ok(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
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
    let query = args.get("q").and_then(Value::as_str);
    let tags = state.storage.list_tags(query, false)?;
    Ok(json!({ "tags": tags }))
}

fn tool_create_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let kind = parse_item_kind(req_nonempty_str(args, "kind")?)?;
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let content_inline = match args.get("content_inline") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let folder_id = args
        .get("folder_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    if state.folder_scope.is_some() || folder_id.is_some() {
        state.ensure_folder_accessible(folder_id.as_deref())?;
    }
    let encrypt_to_vault = is_vault_folder(&state.storage, folder_id.as_deref())?;
    let blob_sha256 = args
        .get("blob_sha256")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if encrypt_to_vault && blob_sha256.is_some() {
        return Err(CliError::InvalidInput(
            "cannot attach plaintext blob_sha256 to a Privacy Vault item".to_string(),
        )
        .into());
    }
    if let Some(sha) = blob_sha256.as_deref() {
        let blob_meta = state
            .storage
            .get_blob_meta(sha)?
            .ok_or_else(|| CliError::NotFound(format!("referenced blob not found: {sha}")))?;
        if blob_meta.is_encrypted {
            return Err(CliError::InvalidInput(
                "encrypted blobs cannot be attached via MCP".to_string(),
            )
            .into());
        }
    }

    let item_id = match args.get("id").and_then(Value::as_str) {
        Some(raw_id) => {
            let trimmed = raw_id.trim();
            if trimmed.is_empty() {
                return Err(ToolDispatchError::InvalidArgs(
                    "id must not be empty".to_string(),
                ));
            }
            if state.storage.get_item(trimmed)?.is_some() {
                return Err(CliError::Conflict(format!("item already exists: {trimmed}")).into());
            }
            trimmed.to_string()
        }
        None => new_uuid()?,
    };

    let mime_type = args
        .get("mime_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| kind.default_mime_type().to_string());
    let metadata = args.get("metadata").cloned();
    let pinned = args.get("pinned").and_then(Value::as_bool);
    let tag_names = opt_str_list(args, "tags");

    if let Some(body) = content_inline.as_deref() {
        if body.len() > MAX_INLINE_CONTENT_BYTES {
            return Err(
                CliError::InvalidInput("content exceeds 256 KiB inline limit".to_string()).into(),
            );
        }
        if kind == ItemKind::Json {
            let _ = validate_json(body)?;
        }
    }

    let ts = now_ms();
    let tag_ids = resolve_or_create_tag_ids(&state.storage, &tag_names, ts)?;

    let (stored_title, stored_content, encryption_mode, encryption_meta, stored_tag_names) =
        if encrypt_to_vault {
            let vmk = state
                .vmk
                .as_ref()
                .ok_or_else(|| CliError::VaultLocked("vault is locked".to_string()))?;
            let (ph, enc_content, meta) =
                encrypt_item_fields(vmk, &item_id, &title, content_inline.as_deref())?;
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
                content_inline.clone(),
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
            blob_sha256,
            mime_type: Some(mime_type),
            metadata,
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
            &into_decrypted_data(title.clone(), content_inline.clone()),
            &tag_names,
            &tag_ids,
        )?;
    }
    enqueue_item_upsert(&state.storage, &detail, None, ts)?;

    let reloaded = state.storage.get_item_detail(&item_id)?.unwrap_or(detail);
    let out_tags: Vec<String> = reloaded.tags.into_iter().map(|t| t.name).collect();
    Ok(json!({
        "id": reloaded.item.id,
        "folder_id": reloaded.item.folder_id,
        "kind": reloaded.item.kind,
        "mime_type": reloaded.item.mime_type,
        "title": title,
        "content_inline": content_inline,
        "blob_sha256": reloaded.item.blob_sha256,
        "byte_size": reloaded.item.byte_size,
        "metadata": reloaded.item.metadata,
        "tags": out_tags,
        "pinned": reloaded.item.pinned,
        "revision": reloaded.item.revision,
        "created_at": reloaded.item.created_at,
        "updated_at": reloaded.item.updated_at
    }))
}

fn tool_update_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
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
    let next_kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(parse_item_kind)
        .transpose()?
        .unwrap_or(existing.item.kind);
    let next_mime = args
        .get("mime_type")
        .and_then(Value::as_str)
        .map(str::to_string);
    let next_metadata = args.get("metadata").cloned();

    let mode = args
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("replace");

    let (next_plaintext_body, content_changed, clear_blob) = match mode {
        "replace" => match args.get("content_inline") {
            Some(Value::Null) => (None, true, false),
            Some(Value::String(s)) => (Some(s.clone()), true, true),
            _ => match args.get("content").and_then(Value::as_str) {
                Some(s) => (Some(s.to_string()), true, true),
                None => (current_view.content_inline.clone(), false, false),
            },
        },
        "append" => {
            if existing.item.blob_sha256.is_some() && current_view.content_inline.is_none() {
                return Err(CliError::InvalidInput(
                    "cannot apply targeted text edit to binary or blob-backed item".to_string(),
                )
                .into());
            }
            let base = current_view.content_inline.as_deref().unwrap_or("");
            let delta = args
                .get("content")
                .or_else(|| args.get("content_inline"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (Some(format!("{base}{delta}")), true, true)
        }
        "prepend" => {
            if existing.item.blob_sha256.is_some() && current_view.content_inline.is_none() {
                return Err(CliError::InvalidInput(
                    "cannot apply targeted text edit to binary or blob-backed item".to_string(),
                )
                .into());
            }
            let base = current_view.content_inline.as_deref().unwrap_or("");
            let delta = args
                .get("content")
                .or_else(|| args.get("content_inline"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (Some(format!("{delta}{base}")), true, true)
        }
        "replace_range" => {
            if existing.item.blob_sha256.is_some() && current_view.content_inline.is_none() {
                return Err(CliError::InvalidInput(
                    "cannot apply targeted text edit to binary or blob-backed item".to_string(),
                )
                .into());
            }
            let start_line = args
                .get("start_line")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .ok_or_else(|| {
                    ToolDispatchError::InvalidArgs(
                        "replace_range requires start_line and end_line".to_string(),
                    )
                })?;
            let end_line = args
                .get("end_line")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .ok_or_else(|| {
                    ToolDispatchError::InvalidArgs(
                        "replace_range requires start_line and end_line".to_string(),
                    )
                })?;
            if end_line < start_line {
                return Err(ToolDispatchError::InvalidArgs(
                    "end_line must be >= start_line".to_string(),
                ));
            }
            let base = current_view.content_inline.as_deref().unwrap_or("");
            let mut lines: Vec<String> = base
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                .collect();
            let start_idx = start_line - 1;
            if start_idx > lines.len() {
                return Err(
                    CliError::InvalidInput("start_line is beyond end of item".to_string()).into(),
                );
            }
            let end_idx = end_line.min(lines.len());
            let replacement_text = args
                .get("content")
                .or_else(|| args.get("content_inline"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let replacement_lines: Vec<String> = if replacement_text.is_empty() {
                Vec::new()
            } else {
                replacement_text
                    .split('\n')
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                    .collect()
            };
            lines.splice(start_idx..end_idx, replacement_lines);
            (Some(lines.join("\n")), true, true)
        }
        "json_patch" => {
            if existing.item.blob_sha256.is_some() && current_view.content_inline.is_none() {
                return Err(CliError::InvalidInput(
                    "cannot apply json_patch to binary or blob-backed item".to_string(),
                )
                .into());
            }
            let patch_val = args.get("patch").ok_or_else(|| {
                ToolDispatchError::InvalidArgs(
                    "json_patch mode requires patch operations".to_string(),
                )
            })?;
            let ops: Vec<JsonPatchOp> = serde_json::from_value(patch_val.clone())?;
            let base_src = if current_view.content_inline.is_none() {
                "null"
            } else {
                current_view.content_inline.as_deref().unwrap_or("")
            };
            let doc = validate_json(base_src)?;
            let patched = apply_json_patch(&doc, &ops)?;
            let pretty = format_json(&serde_json::to_string(&patched)?, true)?;
            (Some(pretty), true, true)
        }
        _ => {
            return Err(ToolDispatchError::InvalidArgs(format!(
                "unsupported update mode: {mode}"
            )));
        }
    };

    if let Some(body) = next_plaintext_body.as_deref() {
        if body.len() > MAX_INLINE_CONTENT_BYTES {
            return Err(CliError::InvalidInput(
                "updated inline content exceeds 256 KiB limit".to_string(),
            )
            .into());
        }
        if next_kind == ItemKind::Json && (content_changed || next_kind != existing.item.kind) {
            let _ = validate_json(body)?;
        }
    }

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
            return Err(ToolDispatchError::InvalidArgs(
                "folder_id must be string or null".to_string(),
            ));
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
        patch_blob_sha256,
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
            if clear_blob { Some(None) } else { None },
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
            if content_changed {
                Some(next_plaintext_body.clone())
            } else {
                None
            },
            if clear_blob { Some(None) } else { None },
            None,
            None,
            None,
            None,
        )
    };

    let patch = ItemPatch {
        kind: (next_kind != existing.item.kind).then_some(next_kind),
        title: patch_title,
        content_inline: patch_content,
        blob_sha256: patch_blob_sha256,
        mime_type: next_mime,
        metadata: next_metadata,
        extracted_text: patch_extracted_text,
        folder_id: folder_patch,
        encryption_mode: patch_enc_mode,
        encryption_meta: patch_enc_meta,
        ai_index_status: patch_ai_status,
        pinned: args.get("pinned").and_then(Value::as_bool),
        tags: None,
        tag_ids: next_tag_ids,
        base_revision: existing.item.revision,
    };

    let transitioned_to_e2ee = !was_e2ee && should_be_e2ee;
    let updated = if transitioned_to_e2ee {
        let vmk = state
            .vmk
            .as_ref()
            .ok_or_else(|| CliError::VaultLocked("vault is locked".to_string()))?;
        let mutation_id = new_uuid()?;
        state.storage.patch_item_for_vault_transition(
            item_id,
            patch,
            MCP_ACTOR,
            ts,
            typica_storage::VaultTransitionOptions {
                vmk,
                key_id: crate::config::SYNC_STATE_DEFAULT_KEY_ID,
                client_mutation_id: &mutation_id,
                fallback_base_revision: None,
            },
        )?
    } else {
        state.storage.patch_item(item_id, patch, MCP_ACTOR, ts)?
    };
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

    if !transitioned_to_e2ee {
        enqueue_item_upsert(&state.storage, &updated, Some(existing.item.revision), ts)?;
    }

    let out_tags: Vec<String> = updated.tags.into_iter().map(|t| t.name).collect();
    Ok(json!({
        "id": updated.item.id,
        "folder_id": updated.item.folder_id,
        "kind": updated.item.kind,
        "mime_type": updated.item.mime_type,
        "title": next_title,
        "content_inline": next_plaintext_body,
        "blob_sha256": updated.item.blob_sha256,
        "byte_size": updated.item.byte_size,
        "metadata": updated.item.metadata,
        "tags": out_tags,
        "pinned": updated.item.pinned,
        "revision": updated.item.revision,
        "created_at": updated.item.created_at,
        "updated_at": updated.item.updated_at
    }))
}

fn tool_delete_item(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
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
        "ok": true,
        "id": item_id,
        "permanent": false,
        "deleted_at": ts
    }))
}

fn tool_get_backlinks(state: &McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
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
    let item_id = req_nonempty_str(args, "id")?;
    let item = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&item)?;

    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let mut revisions = state.storage.list_item_revisions(item_id)?;
    revisions.truncate(limit);
    Ok(json!({
        "item_id": item_id,
        "revisions": revisions
    }))
}

fn tool_restore_revision(state: &mut McpState, args: &Value) -> Result<Value, ToolDispatchError> {
    let item_id = req_nonempty_str(args, "id")?;
    let revision = args
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| ToolDispatchError::InvalidArgs("missing revision number".to_string()))?;
    let existing = state
        .storage
        .get_item(item_id)?
        .ok_or_else(|| CliError::NotFound(format!("item not found: {item_id}")))?;
    state.ensure_item_accessible(&existing)?;

    if let Some(base_rev) = args.get("base_revision").and_then(Value::as_u64)
        && base_rev != existing.revision
    {
        return Err(CliError::Conflict(format!(
            "revision conflict: expected {base_rev}, current is {}",
            existing.revision
        ))
        .into());
    }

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
        let item_patch = ItemPatch {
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
        };
        let transitioned_to_e2ee = existing.encryption_mode == EncryptionMode::None;
        let restored = if transitioned_to_e2ee {
            let mutation_id = new_uuid()?;
            state.storage.patch_item_for_vault_transition(
                item_id,
                item_patch,
                MCP_ACTOR,
                ts,
                typica_storage::VaultTransitionOptions {
                    vmk,
                    key_id: crate::config::SYNC_STATE_DEFAULT_KEY_ID,
                    client_mutation_id: &mutation_id,
                    fallback_base_revision: None,
                },
            )?
        } else {
            state
                .storage
                .patch_item(item_id, item_patch, MCP_ACTOR, ts)?
        };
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
        if !transitioned_to_e2ee {
            enqueue_item_upsert_clearing_deleted(
                &state.storage,
                &restored,
                Some(existing.revision),
                existing.deleted_at.is_some(),
                ts,
            )?;
        }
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
    enqueue_item_upsert_clearing_deleted(
        &state.storage,
        &restored,
        Some(existing.revision),
        existing.deleted_at.is_some(),
        ts,
    )?;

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
            Ok(mut items) => {
                items.sort_by(|a, b| {
                    b.updated_at
                        .cmp(&a.updated_at)
                        .then_with(|| a.id.cmp(&b.id))
                });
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
                        "folder_id": item.folder_id,
                        "kind": item.kind,
                        "mime_type": item.mime_type,
                        "title": title,
                        "byte_size": item.byte_size,
                        "revision": item.revision,
                        "updated_at": item.updated_at
                    }));
                    if recent.len() >= 20 {
                        break;
                    }
                }
                return jsonrpc_ok(
                    req_id,
                    json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": serde_json::to_string_pretty(&json!({ "items": recent })).unwrap_or_default()
                        }]
                    }),
                );
            }
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        }
    }

    if let Some(item_id) = uri.strip_prefix("typica://items/") {
        if item_id.is_empty() || item_id.contains('/') {
            return jsonrpc_err(req_id, -32002, &format!("Resource not found: {uri}"));
        }
        let Ok(Some(detail)) = state.storage.get_item_detail(item_id) else {
            return jsonrpc_err(req_id, -32002, &format!("Resource not found: {item_id}"));
        };
        if detail.item.deleted_at.is_some() {
            return jsonrpc_err(req_id, -32002, &format!("Resource not found: {item_id}"));
        }
        if let Err(e) = state.ensure_item_accessible(&detail.item) {
            return jsonrpc_err(req_id, -32003, &e.to_string());
        }
        let allowed = match state.allowed_folder_ids() {
            Ok(a) => a,
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        };
        let dec = match decrypt_item_fields(
            &state.storage,
            state.vmk.as_ref(),
            &detail.item,
            allowed.as_ref(),
        ) {
            Ok(d) => d,
            Err(e) => return jsonrpc_err(req_id, -32003, &e.to_string()),
        };
        let mime = if detail.item.mime_type.is_empty() {
            detail.item.kind.default_mime_type().to_string()
        } else {
            detail.item.mime_type.clone()
        };
        let tag_names: Vec<String> = detail.tags.into_iter().map(|t| t.name).collect();
        let payload = json!({
            "id": detail.item.id,
            "folder_id": detail.item.folder_id,
            "kind": detail.item.kind,
            "mime_type": mime,
            "title": dec.title,
            "content_inline": dec.content_inline,
            "extracted_text": detail.item.extracted_text,
            "blob_sha256": detail.item.blob_sha256,
            "byte_size": detail.item.byte_size,
            "metadata": detail.item.metadata,
            "tags": tag_names,
            "revision": detail.item.revision,
            "updated_at": detail.item.updated_at
        });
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

    if let Some(folder_raw) = uri.strip_prefix("typica://folders/") {
        if folder_raw.is_empty() || folder_raw.contains('/') {
            return jsonrpc_err(req_id, -32002, &format!("Unknown resource URI: {uri}"));
        }
        let (folder_json, target_folder) = if folder_raw == "root" {
            if let Err(e) = state.check_folder_scope(None) {
                return jsonrpc_err(req_id, -32003, &e.to_string());
            }
            (Value::Null, None)
        } else {
            if let Err(e) = state.ensure_folder_accessible(Some(folder_raw)) {
                return jsonrpc_err(req_id, -32003, &e.to_string());
            }
            let Ok(Some(folder)) = state.storage.get_folder(folder_raw) else {
                return jsonrpc_err(req_id, -32002, "Folder not found");
            };
            if folder.deleted_at.is_some() {
                return jsonrpc_err(req_id, -32002, "Folder not found");
            }
            (
                serde_json::to_value(folder).unwrap_or(Value::Null),
                Some(folder_raw.to_string()),
            )
        };
        let allowed = match state.allowed_folder_ids() {
            Ok(a) => a,
            Err(e) => return jsonrpc_err(req_id, -32603, &e.to_string()),
        };
        let mut items = match list_all_items(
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
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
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
                "kind": item.kind,
                "mime_type": item.mime_type,
                "title": title,
                "byte_size": item.byte_size,
                "folder_id": item.folder_id,
                "revision": item.revision,
                "updated_at": item.updated_at
            }));
            if payload.len() >= 200 {
                break;
            }
        }
        let body = json!({
            "folder": folder_json,
            "items": payload
        });
        return jsonrpc_ok(
            req_id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string_pretty(&body).unwrap_or_default()
                }]
            }),
        );
    }

    jsonrpc_err(req_id, -32002, &format!("Unknown resource URI: {uri}"))
}

pub fn resource_definitions() -> Vec<Value> {
    canonical_schema()["resources"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|r| {
                    r.get("uri")
                        .and_then(Value::as_str)
                        .is_some_and(|u| !u.contains('{'))
                })
                .map(|r| {
                    json!({
                        "uri": r["uri"],
                        "name": r["name"],
                        "description": r["description"],
                        "mimeType": r["mimeType"]
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn resource_template_definitions() -> Vec<Value> {
    canonical_schema()["resourceTemplates"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn tool_definitions() -> Vec<Value> {
    canonical_schema()["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|t| {
                    json!({
                        "name": t["name"],
                        "description": t["description"],
                        "inputSchema": t["inputSchema"],
                        "annotations": t["annotations"]
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::tempdir;
    use typica_model::{EncryptionMode, ItemCreate, ItemKind};
    use typica_storage::Storage;

    use super::{McpServerConfig, McpState, execute_tool, parse_iso_timestamp_ms};
    use crate::query::DEFAULT_GET_MAX_CHARS;

    fn test_state() -> (tempfile::TempDir, McpState) {
        let dir = tempdir().expect("tempdir");
        let storage = Storage::open(dir.path().join("test.db")).expect("open storage");
        let state = McpState::new(storage, McpServerConfig::default()).expect("mcp state");
        (dir, state)
    }

    fn call_tool_ok(
        state: &mut McpState,
        name: &str,
        args: serde_json::Value,
    ) -> serde_json::Value {
        match execute_tool(state, name, &args) {
            Ok(v) => v,
            Err(super::ToolDispatchError::UnknownTool(t)) => panic!("unknown tool: {t}"),
            Err(super::ToolDispatchError::InvalidArgs(msg)) => panic!("invalid args: {msg}"),
            Err(super::ToolDispatchError::Exec(err)) => panic!("exec error: {err}"),
        }
    }

    fn create_test_item(state: &McpState, id: &str, kind: ItemKind, content: String) {
        state
            .storage
            .create_item(
                ItemCreate {
                    id: Some(id.to_string()),
                    kind,
                    title: Some(id.to_string()),
                    content_inline: Some(content),
                    blob_sha256: None,
                    mime_type: Some(kind.default_mime_type().to_string()),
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
                "test",
                100,
            )
            .expect("create item");
    }

    #[test]
    fn parse_iso_timestamp_ms_preserves_fractional_seconds_and_offsets() {
        let base = 1_767_225_600_000_i64;
        assert_eq!(parse_iso_timestamp_ms("2026-01-01T00:00:00Z"), Some(base));
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T00:00:00.000Z"),
            Some(base)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T00:00:00.5Z"),
            Some(base + 500)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T00:00:00.05Z"),
            Some(base + 50)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T00:00:00.999Z"),
            Some(base + 999)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T00:00:00.123456Z"),
            Some(base + 123)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2026-01-01T02:00:00.999+02:00"),
            Some(base + 999)
        );
        assert_eq!(
            parse_iso_timestamp_ms("2025-12-31T18:30:00.250-05:30"),
            Some(base + 250)
        );
        assert_eq!(parse_iso_timestamp_ms("2026-01-01T00:00:00.Z"), None);
        assert_eq!(parse_iso_timestamp_ms("2026-01-01T00:00:00.abcZ"), None);
        assert_eq!(parse_iso_timestamp_ms("2026-01-01T00:00:00+25:00"), None);
    }

    #[test]
    fn read_item_slice_bounds_default_json_reads() {
        let (_dir, mut state) = test_state();

        let entries: Vec<_> = (0..300)
            .map(|i| json!({ "idx": i, "payload": "z".repeat(200) }))
            .collect();
        let pretty_json = serde_json::to_string_pretty(&json!({
            "small_key": "ok",
            "items": entries
        }))
        .expect("pretty json");
        assert!(pretty_json.len() > 60_000);
        create_test_item(&state, "json-pretty", ItemKind::Json, pretty_json);

        let minified_json = format!(r#"{{"small_key":"ok","blob":"{}"}}"#, "m".repeat(50_000));
        create_test_item(&state, "json-minified", ItemKind::Json, minified_json);

        let default_pretty = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "json-pretty" }),
        );
        assert_eq!(default_pretty["mode"], "lines");
        assert_eq!(default_pretty["truncated"], true);
        assert!(
            default_pretty["text"]
                .as_str()
                .expect("text")
                .chars()
                .count()
                <= DEFAULT_GET_MAX_CHARS
        );
        assert!(default_pretty["lines"].as_array().expect("lines").len() <= 50);

        let default_minified = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "json-minified" }),
        );
        assert_eq!(default_minified["mode"], "lines");
        assert_eq!(default_minified["truncated"], true);
        assert_eq!(
            default_minified["text"]
                .as_str()
                .expect("text")
                .chars()
                .count(),
            DEFAULT_GET_MAX_CHARS
        );
        assert!(default_minified["next_line"].is_null());
        assert_eq!(default_minified["next_offset"], DEFAULT_GET_MAX_CHARS);
        let hint = default_minified["hint"].as_str().expect("hint");
        assert!(hint.contains(&format!("get_item(offset={DEFAULT_GET_MAX_CHARS})")));

        let root_jsonpath = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "json-minified", "mode": "jsonpath" }),
        );
        assert_eq!(root_jsonpath["mode"], "jsonpath");
        assert_eq!(root_jsonpath["truncated"], true);
        assert_eq!(root_jsonpath["matches"], json!([]));
        assert!(root_jsonpath["hint"].as_str().is_some());

        let array_jsonpath = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "json-pretty", "jsonpath": "$.items[*]" }),
        );
        assert_eq!(array_jsonpath["mode"], "jsonpath");
        assert_eq!(array_jsonpath["truncated"], true);
        let returned_matches = array_jsonpath["matches"].as_array().expect("matches");
        assert!(!returned_matches.is_empty());
        assert!(returned_matches.len() < 300);
        assert!(
            serde_json::to_string(returned_matches)
                .expect("serialize")
                .chars()
                .count()
                <= DEFAULT_GET_MAX_CHARS
        );

        let small_jsonpath = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "json-pretty", "jsonpath": "$.small_key" }),
        );
        assert_eq!(small_jsonpath["truncated"], false);
        assert_eq!(small_jsonpath["matches"], json!(["ok"]));
    }

    #[test]
    fn read_item_slice_emits_intra_line_continuation_for_long_single_line() {
        let (_dir, mut state) = test_state();

        let body = format!(
            "hdr\n{}\ntail-line",
            "a".repeat(DEFAULT_GET_MAX_CHARS + 4_000)
        );
        create_test_item(&state, "long-mid-line", ItemKind::Plaintext, body);

        let slice = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "long-mid-line", "start_line": 2 }),
        );
        assert_eq!(slice["start_line"], 2);
        assert_eq!(slice["end_line"], 2);
        assert_eq!(slice["lines"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            slice["text"].as_str().map(|s| s.chars().count()),
            Some(DEFAULT_GET_MAX_CHARS)
        );
        assert_eq!(slice["truncated"], true);
        assert!(slice["next_line"].is_null());
        let expected_offset = 4 + DEFAULT_GET_MAX_CHARS;
        assert_eq!(slice["next_offset"], expected_offset);
        let hint = slice["hint"].as_str().expect("continuation hint");
        assert!(hint.contains(&format!("get_item(offset={expected_offset})")));

        let resumed = call_tool_ok(
            &mut state,
            "get_item",
            json!({ "id": "long-mid-line", "offset": expected_offset }),
        );
        assert_eq!(
            resumed["content_inline"],
            format!("{}\ntail-line", "a".repeat(4_000))
        );

        let crlf_body = format!("prefix\r\n{}", "b".repeat(DEFAULT_GET_MAX_CHARS + 2_000));
        create_test_item(&state, "long-crlf-line", ItemKind::Plaintext, crlf_body);
        let crlf_slice = call_tool_ok(
            &mut state,
            "read_item_slice",
            json!({ "id": "long-crlf-line", "start_line": 2 }),
        );
        assert!(crlf_slice["next_line"].is_null());
        let crlf_offset = 8 + DEFAULT_GET_MAX_CHARS;
        assert_eq!(crlf_slice["next_offset"], crlf_offset);
        let crlf_resumed = call_tool_ok(
            &mut state,
            "get_item",
            json!({ "id": "long-crlf-line", "offset": crlf_offset }),
        );
        assert_eq!(crlf_resumed["content_inline"], "b".repeat(2_000));
    }
}

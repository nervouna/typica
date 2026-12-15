use std::collections::BTreeMap;
use std::io::Cursor;

use serde_json::{Value, json};
use typica_formats::{
    JsonPatchOp, JsonlFilter, JsonlFilterOp, JsonlQuery, XmlQueryMatch, apply_json_patch,
    evaluate_jsonpath, format_json, query_jsonl_stream, query_xml_nodes, validate_json,
};
use typica_model::{Item, ItemKind};

use crate::config::CliError;

pub const DEFAULT_GET_MAX_CHARS: usize = 16_000;
pub const MAX_GET_MAX_CHARS: usize = 65_536;
pub const DEFAULT_SLICE_LIMIT: usize = 50;

#[derive(Debug, Clone, Default)]
pub struct SliceRequest {
    pub jsonpath: Option<String>,
    pub xpath: Option<String>,
    pub lines: Option<String>,
    pub fields: Option<Vec<String>>,
    pub filter: Option<String>,
    pub max_chars: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct ContentEditSpec {
    pub replace_content: Option<String>,
    pub append: Option<String>,
    pub prepend: Option<String>,
    pub replace_range: Option<(String, String)>,
    pub json_patch: Option<Value>,
}

pub fn parse_line_range(spec: &str) -> Result<(usize, Option<usize>), CliError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidInput("empty line range".to_string()));
    }
    let sep = if trimmed.contains('-') {
        '-'
    } else if trimmed.contains(':') {
        ':'
    } else {
        '\0'
    };
    if sep == '\0' {
        let single: usize = trimmed
            .parse()
            .map_err(|_| CliError::InvalidInput(format!("invalid line number: {spec}")))?;
        if single == 0 {
            return Err(CliError::InvalidInput(
                "line numbers are 1-based".to_string(),
            ));
        }
        return Ok((single, Some(single)));
    }
    let (start_str, end_str) = trimmed.split_once(sep).expect("separator checked");
    let start = if start_str.trim().is_empty() {
        1
    } else {
        let parsed: usize = start_str
            .trim()
            .parse()
            .map_err(|_| CliError::InvalidInput(format!("invalid start line: {spec}")))?;
        if parsed == 0 {
            return Err(CliError::InvalidInput(
                "line numbers are 1-based".to_string(),
            ));
        }
        parsed
    };
    let end = if end_str.trim().is_empty() {
        None
    } else {
        let parsed: usize = end_str
            .trim()
            .parse()
            .map_err(|_| CliError::InvalidInput(format!("invalid end line: {spec}")))?;
        if parsed < start {
            return Err(CliError::InvalidInput(format!(
                "end line {parsed} precedes start line {start}"
            )));
        }
        Some(parsed)
    };
    Ok((start, end))
}

pub fn parse_filter_clause(spec: &str) -> Result<JsonlFilter, CliError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidInput(
            "empty filter expression".to_string(),
        ));
    }
    let operators = [
        ("==", JsonlFilterOp::Eq),
        ("!=", JsonlFilterOp::Neq),
        (">=", JsonlFilterOp::Gte),
        ("<=", JsonlFilterOp::Lte),
        ("~=", JsonlFilterOp::Contains),
        (">", JsonlFilterOp::Gt),
        ("<", JsonlFilterOp::Lt),
        ("=", JsonlFilterOp::Eq),
    ];
    for (token, op) in operators {
        if let Some((field, value)) = trimmed.split_once(token) {
            let field_clean = field.trim();
            if field_clean.is_empty() {
                return Err(CliError::InvalidInput(format!(
                    "missing field name in filter: {spec}"
                )));
            }
            let raw_val = value.trim().trim_matches('"').trim_matches('\'');
            let parsed_value = serde_json::from_str::<Value>(raw_val)
                .unwrap_or_else(|_| Value::String(raw_val.to_string()));
            return Ok(JsonlFilter {
                field: field_clean.to_string(),
                op,
                value: Some(parsed_value),
            });
        }
    }
    Err(CliError::InvalidInput(format!(
        "invalid filter syntax '{spec}'; expected field=value"
    )))
}

pub fn truncate_chars(
    text: &str,
    offset: usize,
    max_chars: usize,
) -> (String, usize, bool, Option<usize>) {
    let total_chars = text.chars().count();
    if offset >= total_chars {
        return (String::new(), total_chars, false, None);
    }
    let taken: String = text.chars().skip(offset).take(max_chars).collect();
    let taken_len = taken.chars().count();
    let next = offset + taken_len;
    let truncated = next < total_chars;
    (taken, total_chars, truncated, truncated.then_some(next))
}

pub fn slice_item(
    item: &Item,
    plaintext_content: Option<&str>,
    req: &SliceRequest,
) -> Result<Value, CliError> {
    let raw = plaintext_content
        .ok_or_else(|| CliError::InvalidInput("item has no inline text content".to_string()))?;
    let cap = req
        .max_chars
        .unwrap_or(DEFAULT_GET_MAX_CHARS)
        .min(MAX_GET_MAX_CHARS);

    if let Some(jp) = req.jsonpath.as_deref() {
        let doc = validate_json(raw)?;
        let matches = evaluate_jsonpath(&doc, jp)?;
        let serialized = serde_json::to_string(&matches)?;
        let truncated = serialized.chars().count() > cap;
        let out_matches = if truncated {
            let mut acc = Vec::new();
            let mut used = 2usize;
            for m in matches {
                let s = serde_json::to_string(&m)?;
                if used + s.len() + 1 > cap && !acc.is_empty() {
                    break;
                }
                used += s.len() + 1;
                acc.push(m);
            }
            acc
        } else {
            matches
        };
        return Ok(json!({
            "item_id": item.id,
            "kind": item.kind,
            "slice_kind": "jsonpath",
            "jsonpath": jp,
            "matches": out_matches,
            "truncated": truncated
        }));
    }

    if let Some(xp) = req.xpath.as_deref() {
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
        let serialized = serde_json::to_string(&matches)?;
        let truncated = serialized.chars().count() > cap;
        return Ok(json!({
            "item_id": item.id,
            "kind": item.kind,
            "slice_kind": "xpath",
            "xpath": xp,
            "matches": matches,
            "truncated": truncated
        }));
    }

    if item.kind == ItemKind::Jsonl
        && (req.filter.is_some() || req.fields.is_some() || req.lines.is_some())
    {
        let filters = match req.filter.as_deref() {
            Some(expr) => vec![parse_filter_clause(expr)?],
            None => Vec::new(),
        };
        let (offset, limit) = match req.lines.as_deref() {
            Some(range_spec) => {
                let (start, end) = parse_line_range(range_spec)?;
                let lim = end.map(|e| e - start + 1).unwrap_or(DEFAULT_SLICE_LIMIT);
                (start - 1, lim)
            }
            None => (0, DEFAULT_SLICE_LIMIT),
        };
        let query = JsonlQuery {
            fields: req.fields.clone(),
            filters,
            where_eq: BTreeMap::new(),
            offset,
            limit,
        };
        let viewport = query_jsonl_stream(Cursor::new(raw.as_bytes()), &query)?;
        let has_more = viewport.offset + viewport.rows.len() < viewport.matched_rows;
        return Ok(json!({
            "item_id": item.id,
            "kind": item.kind,
            "slice_kind": "jsonl",
            "total_lines": viewport.total_rows,
            "matched_rows": viewport.matched_rows,
            "offset": viewport.offset,
            "has_more": has_more,
            "records": viewport.rows
        }));
    }

    let all_lines: Vec<&str> = raw.split('\n').collect();
    let total_lines = all_lines.len();
    let (start_idx, end_idx) = match req.lines.as_deref() {
        Some(range_spec) => {
            let (s, e) = parse_line_range(range_spec)?;
            let start0 = s.saturating_sub(1).min(total_lines);
            let end0 = e.unwrap_or(total_lines).min(total_lines);
            (start0, end0)
        }
        None => (0, total_lines.min(DEFAULT_SLICE_LIMIT)),
    };
    let joined = if start_idx >= end_idx {
        String::new()
    } else {
        all_lines[start_idx..end_idx].join("\n")
    };
    let (content, _chars, truncated, _next) = truncate_chars(&joined, 0, cap);
    Ok(json!({
        "item_id": item.id,
        "kind": item.kind,
        "slice_kind": "lines",
        "start_line": start_idx + 1,
        "end_line": end_idx,
        "total_lines": total_lines,
        "content": content,
        "truncated": truncated
    }))
}

pub fn apply_content_edit(
    kind: ItemKind,
    current_content: &str,
    edit: &ContentEditSpec,
) -> Result<Option<String>, CliError> {
    let mut updated: Option<String> = None;

    if let Some(rep) = &edit.replace_content {
        updated = Some(rep.clone());
    }

    if let Some((old_text, new_text)) = &edit.replace_range {
        let base = updated.as_deref().unwrap_or(current_content);
        let match_count = base.matches(old_text.as_str()).count();
        if match_count == 0 {
            return Err(CliError::InvalidInput(
                "replace_range target text was not found".to_string(),
            ));
        }
        if match_count > 1 {
            return Err(CliError::InvalidInput(
                "replace_range target text matched multiple occurrences".to_string(),
            ));
        }
        updated = Some(base.replacen(old_text.as_str(), new_text.as_str(), 1));
    }

    if let Some(patch_val) = &edit.json_patch {
        if kind != ItemKind::Json {
            return Err(CliError::InvalidInput(
                "json_patch is only supported on json items".to_string(),
            ));
        }
        let base = updated.as_deref().unwrap_or(current_content);
        let doc = validate_json(base)?;
        let ops: Vec<JsonPatchOp> = serde_json::from_value(patch_val.clone())?;
        let patched = apply_json_patch(&doc, &ops)?;
        let pretty = format_json(&serde_json::to_string(&patched)?, true)?;
        updated = Some(pretty);
    }

    if let Some(pre) = &edit.prepend {
        let base = updated.as_deref().unwrap_or(current_content);
        updated = Some(format!("{pre}{base}"));
    }

    if let Some(app) = &edit.append {
        let base = updated.as_deref().unwrap_or(current_content);
        updated = Some(format!("{base}{app}"));
    }

    if let Some(next_text) = &updated {
        if kind == ItemKind::Json {
            let _ = validate_json(next_text)?;
        }
        if next_text.len() > typica_model::MAX_INLINE_CONTENT_BYTES {
            return Err(CliError::InvalidInput(
                "inline content exceeds 256 KiB limit".to_string(),
            ));
        }
    }

    Ok(updated)
}

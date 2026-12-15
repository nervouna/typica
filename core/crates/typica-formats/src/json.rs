use crate::error::FormatError;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};
use std::cmp::Ordering;
use std::collections::HashSet;

pub fn validate_json(input: &str) -> Result<Value, FormatError> {
    serde_json::from_str(input).map_err(|e| FormatError::InvalidJson(e.to_string()))
}

pub fn format_json(input: &str, pretty: bool) -> Result<String, FormatError> {
    let parsed = validate_json(input)?;
    if pretty {
        serde_json::to_string_pretty(&parsed).map_err(|e| FormatError::InvalidJson(e.to_string()))
    } else {
        serde_json::to_string(&parsed).map_err(|e| FormatError::InvalidJson(e.to_string()))
    }
}

enum ExactNumber {
    Int(i128),
    Float(f64),
}

fn to_exact_number(n: &Number) -> Option<ExactNumber> {
    if let Some(i) = n.as_i64() {
        Some(ExactNumber::Int(i128::from(i)))
    } else if let Some(u) = n.as_u64() {
        Some(ExactNumber::Int(i128::from(u)))
    } else {
        n.as_f64().map(ExactNumber::Float)
    }
}

fn compare_int_and_float(i: i128, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f == f64::INFINITY {
        return Some(Ordering::Less);
    }
    if f == f64::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    const MIN_I128_F64: f64 = i128::MIN as f64;
    const I128_UPPER_F64: f64 = (1u128 << 127) as f64;
    if f < MIN_I128_F64 {
        return Some(Ordering::Greater);
    }
    if f >= I128_UPPER_F64 {
        return Some(Ordering::Less);
    }
    let trunc = f.trunc() as i128;
    match i.cmp(&trunc) {
        Ordering::Less => Some(Ordering::Less),
        Ordering::Greater => Some(Ordering::Greater),
        Ordering::Equal => {
            let fract = f.fract();
            if fract > 0.0 {
                Some(Ordering::Less)
            } else if fract < 0.0 {
                Some(Ordering::Greater)
            } else {
                Some(Ordering::Equal)
            }
        }
    }
}

pub(crate) fn compare_json_numbers(a: &Number, b: &Number) -> Option<Ordering> {
    match (to_exact_number(a)?, to_exact_number(b)?) {
        (ExactNumber::Int(ia), ExactNumber::Int(ib)) => Some(ia.cmp(&ib)),
        (ExactNumber::Float(fa), ExactNumber::Float(fb)) => fa.partial_cmp(&fb),
        (ExactNumber::Int(ia), ExactNumber::Float(fb)) => compare_int_and_float(ia, fb),
        (ExactNumber::Float(fa), ExactNumber::Int(ib)) => {
            compare_int_and_float(ib, fa).map(Ordering::reverse)
        }
    }
}

pub(crate) fn compare_json_value_numbers(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => compare_json_numbers(na, nb),
        _ => None,
    }
}

pub fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(ba), Value::Bool(bb)) => ba == bb,
        (Value::Number(na), Value::Number(nb)) => {
            compare_json_numbers(na, nb) == Some(Ordering::Equal)
        }
        (Value::String(sa), Value::String(sb)) => sa == sb,
        (Value::Array(aa), Value::Array(ab)) => {
            aa.len() == ab.len()
                && aa
                    .iter()
                    .zip(ab.iter())
                    .all(|(x, y)| json_values_equal(x, y))
        }
        (Value::Object(oa), Value::Object(ob)) => {
            oa.len() == ob.len()
                && oa
                    .iter()
                    .all(|(k, va)| ob.get(k).is_some_and(|vb| json_values_equal(va, vb)))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterOperator {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
}

#[derive(Debug, Clone)]
enum FilterPredicate {
    Exists {
        path: Vec<String>,
    },
    Compare {
        path: Vec<String>,
        op: FilterOperator,
        value: Value,
    },
}

#[derive(Debug, Clone)]
enum PathStep {
    Child(String),
    Wildcard,
    RecursiveChild(String),
    RecursiveWildcard,
    Index(isize),
    Slice {
        start: Option<isize>,
        end: Option<isize>,
    },
    Filter(FilterPredicate),
}

fn parse_filter_literal(raw: &str) -> Result<Value, FormatError> {
    let trimmed = raw.trim();
    if ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
        || (trimmed.starts_with('"') && trimmed.ends_with('"')))
        && trimmed.len() >= 2
    {
        return Ok(Value::String(trimmed[1..trimmed.len() - 1].to_owned()));
    }
    match trimmed {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "null" => return Ok(Value::Null),
        _ => {}
    }
    if !trimmed.is_empty() {
        if let Ok(int_val) = trimmed.parse::<i64>() {
            return Ok(Value::Number(int_val.into()));
        }
        if let Ok(uint_val) = trimmed.parse::<u64>() {
            return Ok(Value::Number(uint_val.into()));
        }
        if let Ok(float_val) = trimmed.parse::<f64>()
            && let Some(num) = serde_json::Number::from_f64(float_val)
        {
            return Ok(Value::Number(num));
        }
    }
    Err(FormatError::JsonPathSyntax(format!(
        "Invalid filter literal: {trimmed}"
    )))
}

fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

fn parse_at_path(raw: &str) -> Option<Vec<String>> {
    let rest = raw.strip_prefix('@')?;
    if !rest.starts_with('.') {
        return None;
    }
    let mut parts = Vec::new();
    for seg in rest[1..].split('.') {
        if seg.is_empty() || !seg.chars().all(is_key_char) {
            return None;
        }
        parts.push(seg.to_owned());
    }
    if parts.is_empty() { None } else { Some(parts) }
}

fn parse_filter_expression(expr: &str) -> Result<FilterPredicate, FormatError> {
    let trimmed = expr.trim();
    for (op_str, op_kind) in [
        ("==", FilterOperator::Eq),
        ("!=", FilterOperator::Neq),
        (">=", FilterOperator::Gte),
        ("<=", FilterOperator::Lte),
        (">", FilterOperator::Gt),
        ("<", FilterOperator::Lt),
    ] {
        if let Some(op_idx) = find_operator_outside_quotes(trimmed, op_str) {
            let lhs = trimmed[..op_idx].trim();
            let rhs = trimmed[op_idx + op_str.len()..].trim();
            if let Some(path) = parse_at_path(lhs) {
                let value = parse_filter_literal(rhs)?;
                return Ok(FilterPredicate::Compare {
                    path,
                    op: op_kind,
                    value,
                });
            }
        }
    }
    if let Some(path) = parse_at_path(trimmed) {
        return Ok(FilterPredicate::Exists { path });
    }
    Err(FormatError::JsonPathSyntax(format!(
        "Unsupported JSONPath filter expression: {expr}"
    )))
}

fn find_operator_outside_quotes(input: &str, op: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let iter = input.char_indices().peekable();
    for (idx, ch) in iter {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if input[idx..].starts_with(op) {
            if (op == ">" || op == "<") && input[idx..].starts_with(&format!("{op}=")) {
                continue;
            }
            return Some(idx);
        }
    }
    None
}

fn read_bracket_content(input: &str, open_index: usize) -> Result<(String, usize), FormatError> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut skip_next = false;

    for (rel_idx, ch) in input[open_index..].char_indices() {
        let abs_idx = open_index + rel_idx;
        if skip_next {
            skip_next = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                skip_next = true;
                continue;
            }
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch == '[' {
            depth += 1;
            continue;
        }
        if ch == ']' {
            depth -= 1;
            if depth == 0 {
                return Ok((
                    input[open_index + 1..abs_idx].to_owned(),
                    abs_idx + ch.len_utf8(),
                ));
            }
        }
    }

    Err(FormatError::JsonPathSyntax(
        "Unclosed bracket in JSONPath".to_owned(),
    ))
}

fn parse_bracket_step(content: &str) -> Result<PathStep, FormatError> {
    let trimmed = content.trim();
    if trimmed == "*" {
        return Ok(PathStep::Wildcard);
    }
    if ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
        || (trimmed.starts_with('"') && trimmed.ends_with('"')))
        && trimmed.len() >= 2
    {
        return Ok(PathStep::Child(trimmed[1..trimmed.len() - 1].to_owned()));
    }
    if trimmed.starts_with("?(") && trimmed.ends_with(')') {
        let inner = &trimmed[2..trimmed.len() - 1];
        return Ok(PathStep::Filter(parse_filter_expression(inner)?));
    }
    if let Ok(index) = trimmed.parse::<isize>() {
        return Ok(PathStep::Index(index));
    }
    if let Some((start_raw, end_raw)) = trimmed.split_once(':') {
        let start = if start_raw.is_empty() {
            None
        } else {
            Some(start_raw.parse::<isize>().map_err(|_| {
                FormatError::JsonPathSyntax(format!("Invalid bracket selector [{trimmed}]"))
            })?)
        };
        let end = if end_raw.is_empty() {
            None
        } else {
            Some(end_raw.parse::<isize>().map_err(|_| {
                FormatError::JsonPathSyntax(format!("Invalid bracket selector [{trimmed}]"))
            })?)
        };
        return Ok(PathStep::Slice { start, end });
    }
    Err(FormatError::JsonPathSyntax(format!(
        "Invalid bracket selector [{trimmed}]"
    )))
}

fn read_identifier(input: &str, start: usize) -> Option<(String, usize)> {
    let mut end = start;
    for (rel_idx, ch) in input[start..].char_indices() {
        if is_key_char(ch) {
            end = start + rel_idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == start {
        None
    } else {
        Some((input[start..end].to_owned(), end))
    }
}

fn parse_jsonpath(path: &str) -> Result<Vec<PathStep>, FormatError> {
    let trimmed = path.trim();
    if !trimmed.starts_with('$') {
        return Err(FormatError::JsonPathSyntax(
            "JSONPath must start with $".to_owned(),
        ));
    }
    let mut steps = Vec::new();
    let mut i = 1usize;
    while i < trimmed.len() {
        if trimmed[i..].starts_with("..") {
            i += 2;
            if trimmed[i..].starts_with('*') {
                steps.push(PathStep::RecursiveWildcard);
                i += 1;
                continue;
            }
            let (key, next_idx) = read_identifier(trimmed, i).ok_or_else(|| {
                FormatError::JsonPathSyntax(format!(
                    "Expected property name after '..' at index {i}"
                ))
            })?;
            steps.push(PathStep::RecursiveChild(key));
            i = next_idx;
            continue;
        }
        if trimmed[i..].starts_with('.') {
            i += 1;
            if trimmed[i..].starts_with('*') {
                steps.push(PathStep::Wildcard);
                i += 1;
                continue;
            }
            let (key, next_idx) = read_identifier(trimmed, i).ok_or_else(|| {
                FormatError::JsonPathSyntax(format!(
                    "Expected property name after '.' at index {i}"
                ))
            })?;
            steps.push(PathStep::Child(key));
            i = next_idx;
            continue;
        }
        if trimmed[i..].starts_with('[') {
            let (content, next_idx) = read_bracket_content(trimmed, i)?;
            steps.push(parse_bracket_step(&content)?);
            i = next_idx;
            continue;
        }
        let ch = trimmed[i..].chars().next().unwrap_or('?');
        return Err(FormatError::JsonPathSyntax(format!(
            "Unexpected character '{ch}' at index {i}"
        )));
    }
    Ok(steps)
}

fn get_nested_value<'a>(node: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut current = node;
    for key in path {
        match current {
            Value::Object(map) => {
                current = map.get(key)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn is_js_truthy(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn matches_predicate(node: &Value, predicate: &FilterPredicate) -> bool {
    match predicate {
        FilterPredicate::Exists { path } => get_nested_value(node, path).is_some_and(is_js_truthy),
        FilterPredicate::Compare { path, op, value } => {
            let Some(left) = get_nested_value(node, path) else {
                return false;
            };
            match op {
                FilterOperator::Eq => json_values_equal(left, value),
                FilterOperator::Neq => !json_values_equal(left, value),
                FilterOperator::Gt => {
                    compare_json_value_numbers(left, value) == Some(Ordering::Greater)
                }
                FilterOperator::Gte => matches!(
                    compare_json_value_numbers(left, value),
                    Some(Ordering::Greater | Ordering::Equal)
                ),
                FilterOperator::Lt => {
                    compare_json_value_numbers(left, value) == Some(Ordering::Less)
                }
                FilterOperator::Lte => matches!(
                    compare_json_value_numbers(left, value),
                    Some(Ordering::Less | Ordering::Equal)
                ),
            }
        }
    }
}

fn collect_recursive<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(node);
    match node {
        Value::Array(items) => {
            for item in items {
                collect_recursive(item, out);
            }
        }
        Value::Object(map) => {
            for val in map.values() {
                collect_recursive(val, out);
            }
        }
        _ => {}
    }
}

fn resolve_slice_bound(bound: Option<isize>, len: usize, default: usize) -> usize {
    match bound {
        None => default,
        Some(v) if v < 0 => {
            let abs = v.unsigned_abs();
            len.saturating_sub(abs)
        }
        Some(v) => (v as usize).min(len),
    }
}

fn apply_step(nodes: &[Value], step: &PathStep) -> Vec<Value> {
    let mut next = Vec::new();
    for node in nodes {
        match step {
            PathStep::Child(key) => {
                if let Value::Object(map) = node
                    && let Some(val) = map.get(key)
                {
                    next.push(val.clone());
                }
            }
            PathStep::Wildcard => match node {
                Value::Array(items) => next.extend(items.iter().cloned()),
                Value::Object(map) => next.extend(map.values().cloned()),
                _ => {}
            },
            PathStep::RecursiveChild(key) => {
                let mut all = Vec::new();
                collect_recursive(node, &mut all);
                for candidate in all {
                    if let Value::Object(map) = candidate
                        && let Some(val) = map.get(key)
                    {
                        next.push(val.clone());
                    }
                }
            }
            PathStep::RecursiveWildcard => {
                let mut all = Vec::new();
                collect_recursive(node, &mut all);
                for candidate in all {
                    match candidate {
                        Value::Array(items) => next.extend(items.iter().cloned()),
                        Value::Object(map) => next.extend(map.values().cloned()),
                        _ => {}
                    }
                }
            }
            PathStep::Index(index) => {
                if let Value::Array(items) = node {
                    let resolved = if *index < 0 {
                        let abs = index.unsigned_abs();
                        if abs <= items.len() {
                            Some(items.len() - abs)
                        } else {
                            None
                        }
                    } else {
                        Some(*index as usize)
                    };
                    if let Some(idx) = resolved
                        && let Some(item) = items.get(idx)
                    {
                        next.push(item.clone());
                    }
                }
            }
            PathStep::Slice { start, end } => {
                if let Value::Array(items) = node {
                    let s = resolve_slice_bound(*start, items.len(), 0);
                    let e = resolve_slice_bound(*end, items.len(), items.len());
                    if s < e {
                        next.extend(items[s..e].iter().cloned());
                    }
                }
            }
            PathStep::Filter(predicate) => match node {
                Value::Array(items) => {
                    for item in items {
                        if matches_predicate(item, predicate) {
                            next.push(item.clone());
                        }
                    }
                }
                Value::Object(map) => {
                    for item in map.values() {
                        if matches_predicate(item, predicate) {
                            next.push(item.clone());
                        }
                    }
                }
                _ => {}
            },
        }
    }
    next
}

pub fn evaluate_jsonpath(root: &Value, path: &str) -> Result<Vec<Value>, FormatError> {
    let steps = parse_jsonpath(path)?;
    let mut current = vec![root.clone()];
    for step in &steps {
        current = apply_step(&current, step);
    }
    Ok(current)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonPatchOpKind {
    Add,
    Remove,
    Replace,
    Move,
    Copy,
    Test,
}

fn deserialize_optional_patch_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Value::deserialize(deserializer)?))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonPatchOp {
    pub op: JsonPatchOpKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_patch_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

fn forbidden_pointer_keys() -> HashSet<&'static str> {
    HashSet::from(["__proto__", "constructor", "prototype"])
}

fn parse_json_pointer(pointer: &str) -> Result<Vec<String>, FormatError> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    if !pointer.starts_with('/') {
        return Err(FormatError::JsonPatch(format!(
            "Invalid JSON Pointer: {pointer}"
        )));
    }
    let forbidden = forbidden_pointer_keys();
    let mut segments = Vec::new();
    for raw in pointer[1..].split('/') {
        let decoded = raw.replace("~1", "/").replace("~0", "~");
        if forbidden.contains(decoded.as_str()) {
            return Err(FormatError::JsonPatch(format!(
                "Forbidden JSON Pointer key: {decoded}"
            )));
        }
        segments.push(decoded);
    }
    Ok(segments)
}

fn parse_array_index(segment: &str, len: usize, allow_end: bool) -> Result<usize, FormatError> {
    if segment == "-" && allow_end {
        return Ok(len);
    }
    let valid_digits = segment == "0"
        || (!segment.is_empty()
            && !segment.starts_with('0')
            && segment.bytes().all(|b| b.is_ascii_digit()));
    if !valid_digits {
        return Err(FormatError::JsonPatch(format!(
            "Invalid array index: {segment}"
        )));
    }
    let index = segment
        .parse::<usize>()
        .map_err(|_| FormatError::JsonPatch(format!("Invalid array index: {segment}")))?;
    if if allow_end { index > len } else { index >= len } {
        return Err(FormatError::JsonPatch(format!(
            "Array index out of bounds: {segment}"
        )));
    }
    Ok(index)
}

fn resolve_parent_mut<'a>(
    root: &'a mut Value,
    segments: &[String],
) -> Result<(&'a mut Value, String), FormatError> {
    if segments.is_empty() {
        return Err(FormatError::JsonPatch(
            "Operation cannot target root without segments".to_owned(),
        ));
    }
    let mut current = root;
    for seg in &segments[..segments.len() - 1] {
        match current {
            Value::Array(items) => {
                let idx = parse_array_index(seg, items.len(), false)?;
                current = &mut items[idx];
            }
            Value::Object(map) => {
                current = map.get_mut(seg).ok_or_else(|| {
                    FormatError::JsonPatch(format!("Path segment not found: {seg}"))
                })?;
            }
            _ => {
                return Err(FormatError::JsonPatch(format!(
                    "Cannot traverse primitive at: {seg}"
                )));
            }
        }
    }
    Ok((current, segments[segments.len() - 1].clone()))
}

fn get_value_at_pointer<'a>(
    root: &'a Value,
    segments: &[String],
) -> Result<&'a Value, FormatError> {
    let mut current = root;
    for seg in segments {
        match current {
            Value::Array(items) => {
                let idx = parse_array_index(seg, items.len(), false)?;
                current = &items[idx];
            }
            Value::Object(map) => {
                current = map.get(seg).ok_or_else(|| {
                    FormatError::JsonPatch(format!("Path not found: /{}", segments.join("/")))
                })?;
            }
            _ => {
                return Err(FormatError::JsonPatch(format!(
                    "Cannot read segment: {seg}"
                )));
            }
        }
    }
    Ok(current)
}

fn add_at_pointer(
    mut root: Value,
    segments: &[String],
    value: Value,
) -> Result<Value, FormatError> {
    if segments.is_empty() {
        return Ok(value);
    }
    let (parent, key) = resolve_parent_mut(&mut root, segments)?;
    match parent {
        Value::Array(items) => {
            let idx = parse_array_index(&key, items.len(), true)?;
            items.insert(idx, value);
            Ok(root)
        }
        Value::Object(map) => {
            map.insert(key, value);
            Ok(root)
        }
        _ => Err(FormatError::JsonPatch(
            "Target parent is not an object or array".to_owned(),
        )),
    }
}

fn remove_at_pointer(mut root: Value, segments: &[String]) -> Result<(Value, Value), FormatError> {
    if segments.is_empty() {
        return Err(FormatError::JsonPatch(
            "Cannot remove root document".to_owned(),
        ));
    }
    let (parent, key) = resolve_parent_mut(&mut root, segments)?;
    match parent {
        Value::Array(items) => {
            let idx = parse_array_index(&key, items.len(), false)?;
            let removed = items.remove(idx);
            Ok((root, removed))
        }
        Value::Object(map) => {
            let removed = map.remove(&key).ok_or_else(|| {
                FormatError::JsonPatch(format!("Key not found for remove: {key}"))
            })?;
            Ok((root, removed))
        }
        _ => Err(FormatError::JsonPatch(
            "Target parent is not an object or array".to_owned(),
        )),
    }
}

fn replace_at_pointer(
    mut root: Value,
    segments: &[String],
    value: Value,
) -> Result<Value, FormatError> {
    if segments.is_empty() {
        return Ok(value);
    }
    let (parent, key) = resolve_parent_mut(&mut root, segments)?;
    match parent {
        Value::Array(items) => {
            let idx = parse_array_index(&key, items.len(), false)?;
            items[idx] = value;
            Ok(root)
        }
        Value::Object(map) => {
            if !map.contains_key(&key) {
                return Err(FormatError::JsonPatch(format!(
                    "Key not found for replace: {key}"
                )));
            }
            map.insert(key, value);
            Ok(root)
        }
        _ => Err(FormatError::JsonPatch(
            "Target parent is not an object or array".to_owned(),
        )),
    }
}

pub fn apply_json_patch(
    document: &Value,
    operations: &[JsonPatchOp],
) -> Result<Value, FormatError> {
    let mut current = document.clone();
    for op in operations {
        let path_segments = parse_json_pointer(&op.path)?;
        match op.op {
            JsonPatchOpKind::Add => {
                let value = op
                    .value
                    .clone()
                    .ok_or_else(|| FormatError::JsonPatch("add requires 'value'".to_owned()))?;
                current = add_at_pointer(current, &path_segments, value)?;
            }
            JsonPatchOpKind::Remove => {
                current = remove_at_pointer(current, &path_segments)?.0;
            }
            JsonPatchOpKind::Replace => {
                let value = op
                    .value
                    .clone()
                    .ok_or_else(|| FormatError::JsonPatch("replace requires 'value'".to_owned()))?;
                current = replace_at_pointer(current, &path_segments, value)?;
            }
            JsonPatchOpKind::Move => {
                let from = op
                    .from
                    .as_deref()
                    .ok_or_else(|| FormatError::JsonPatch("move requires 'from'".to_owned()))?;
                let from_segments = parse_json_pointer(from)?;
                if path_segments.len() > from_segments.len()
                    && path_segments.starts_with(&from_segments)
                {
                    return Err(FormatError::JsonPatch(
                        "Cannot move value into one of its children".to_owned(),
                    ));
                }
                let (next_root, removed) = remove_at_pointer(current, &from_segments)?;
                current = add_at_pointer(next_root, &path_segments, removed)?;
            }
            JsonPatchOpKind::Copy => {
                let from = op
                    .from
                    .as_deref()
                    .ok_or_else(|| FormatError::JsonPatch("copy requires 'from'".to_owned()))?;
                let from_segments = parse_json_pointer(from)?;
                let copied = get_value_at_pointer(&current, &from_segments)?.clone();
                current = add_at_pointer(current, &path_segments, copied)?;
            }
            JsonPatchOpKind::Test => {
                let expected = op
                    .value
                    .as_ref()
                    .ok_or_else(|| FormatError::JsonPatch("test requires 'value'".to_owned()))?;
                let actual = get_value_at_pointer(&current, &path_segments)?;
                if !json_values_equal(actual, expected) {
                    return Err(FormatError::JsonPatch(format!(
                        "JSON Patch test failed at {}",
                        op.path
                    )));
                }
            }
        }
    }
    Ok(current)
}

pub(crate) fn parse_safe_dot_path(path: &str) -> Result<Vec<String>, FormatError> {
    let forbidden = forbidden_pointer_keys();
    let mut segments = Vec::new();
    for seg in path.split('.') {
        if seg.is_empty() || forbidden.contains(seg) {
            return Err(FormatError::InvalidQuery(format!(
                "Invalid field path: {path}"
            )));
        }
        segments.push(seg.to_owned());
    }
    Ok(segments)
}

pub(crate) fn read_dot_path<'a>(record: &'a Value, segments: &[String]) -> Option<&'a Value> {
    let mut current = record;
    for seg in segments {
        match current {
            Value::Object(map) => {
                current = map.get(seg)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

pub(crate) fn set_dot_path(target: &mut Map<String, Value>, segments: &[String], value: Value) {
    if segments.is_empty() {
        return;
    }
    let mut current = target;
    for seg in &segments[..segments.len() - 1] {
        let entry = current
            .entry(seg.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !matches!(entry, Value::Object(_)) {
            *entry = Value::Object(Map::new());
        }
        current = match entry {
            Value::Object(next_map) => next_map,
            _ => unreachable!(),
        };
    }
    current.insert(segments[segments.len() - 1].clone(), value);
}

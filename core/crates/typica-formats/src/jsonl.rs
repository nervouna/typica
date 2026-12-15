use crate::error::FormatError;
use crate::json::{json_values_equal, parse_safe_dot_path, read_dot_path, set_dot_path};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Seek, SeekFrom};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonlFilterOp {
    Eq,
    Neq,
    Contains,
    Gt,
    Gte,
    Lt,
    Lte,
    In,
    Exists,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonlFilter {
    pub field: String,
    pub op: JsonlFilterOp,
    #[serde(default)]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonlQuery {
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub filters: Vec<JsonlFilter>,
    #[serde(default)]
    pub where_eq: BTreeMap<String, Value>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "default_jsonl_limit")]
    pub limit: usize,
}

fn default_jsonl_limit() -> usize {
    50
}

impl Default for JsonlQuery {
    fn default() -> Self {
        Self {
            fields: None,
            filters: Vec::new(),
            where_eq: BTreeMap::new(),
            offset: 0,
            limit: default_jsonl_limit(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonlPage {
    pub total_rows: usize,
    pub matched_rows: usize,
    pub offset: usize,
    pub limit: usize,
    pub rows: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonlColumnType {
    Null,
    Boolean,
    Integer,
    Number,
    String,
    Array,
    Object,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonlColumnSchema {
    pub name: String,
    pub inferred_type: JsonlColumnType,
    pub nullable: bool,
    pub non_null_count: usize,
    pub total_seen: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonlSchema {
    pub sampled_rows: usize,
    pub columns: Vec<JsonlColumnSchema>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonlIndex {
    stride: usize,
    checkpoints: Vec<u64>,
    total_rows: usize,
    total_lines: usize,
}

impl JsonlIndex {
    pub fn build<R: BufRead>(reader: R) -> Result<Self, FormatError> {
        Self::build_with_stride(reader, 1)
    }

    pub fn build_with_stride<R: BufRead>(
        mut reader: R,
        stride: usize,
    ) -> Result<Self, FormatError> {
        let stride = stride.max(1);
        let mut checkpoints = Vec::new();
        let mut total_rows = 0usize;
        let mut total_lines = 0usize;
        let mut byte_offset = 0u64;
        let mut line_buf = Vec::with_capacity(4096);

        loop {
            line_buf.clear();
            let read_bytes = reader.read_until(b'\n', &mut line_buf)?;
            if read_bytes == 0 {
                break;
            }
            total_lines += 1;
            if line_buf.iter().any(|b| !b.is_ascii_whitespace()) {
                if total_rows.is_multiple_of(stride) {
                    checkpoints.push(byte_offset);
                }
                total_rows += 1;
            }
            byte_offset += read_bytes as u64;
        }

        Ok(Self {
            stride,
            checkpoints,
            total_rows,
            total_lines,
        })
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    pub fn checkpoint_offset(&self, checkpoint_index: usize) -> Option<u64> {
        self.checkpoints.get(checkpoint_index).copied()
    }

    pub fn read_viewport<R: BufRead + Seek>(
        &self,
        reader: &mut R,
        offset: usize,
        limit: usize,
        fields: Option<&[String]>,
    ) -> Result<JsonlPage, FormatError> {
        let parsed_fields = parse_projection_fields(fields)?;
        if offset >= self.total_rows || limit == 0 {
            return Ok(JsonlPage {
                total_rows: self.total_rows,
                matched_rows: self.total_rows,
                offset,
                limit,
                rows: Vec::new(),
            });
        }

        let checkpoint_idx = offset / self.stride;
        let start_offset = self.checkpoints[checkpoint_idx];
        reader.seek(SeekFrom::Start(start_offset))?;

        let mut skip_rows = offset % self.stride;
        let mut rows = Vec::with_capacity(limit.min(self.total_rows - offset));
        let mut row_num = checkpoint_idx * self.stride;
        let mut line_buf = Vec::with_capacity(4096);

        while rows.len() < limit {
            line_buf.clear();
            let read_bytes = reader.read_until(b'\n', &mut line_buf)?;
            if read_bytes == 0 {
                break;
            }
            if !line_buf.iter().any(|b| !b.is_ascii_whitespace()) {
                continue;
            }
            row_num += 1;
            if skip_rows > 0 {
                skip_rows -= 1;
                continue;
            }
            let parsed = parse_jsonl_line(&line_buf, row_num)?;
            rows.push(project_row(&parsed, parsed_fields.as_deref()));
        }

        Ok(JsonlPage {
            total_rows: self.total_rows,
            matched_rows: self.total_rows,
            offset,
            limit,
            rows,
        })
    }
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let mut start = 0usize;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut end = bytes.len();
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &bytes[start..end]
}

fn parse_jsonl_line(line_bytes: &[u8], row_num: usize) -> Result<Value, FormatError> {
    let trimmed = trim_ascii_whitespace(line_bytes);
    let text = std::str::from_utf8(trimmed).map_err(|e| FormatError::InvalidJsonl {
        line: row_num,
        message: e.to_string(),
    })?;
    serde_json::from_str(text).map_err(|e| FormatError::InvalidJsonl {
        line: row_num,
        message: e.to_string(),
    })
}

fn parse_projection_fields(
    fields: Option<&[String]>,
) -> Result<Option<Vec<Vec<String>>>, FormatError> {
    match fields {
        None => Ok(None),
        Some([]) => Ok(None),
        Some(list) => {
            let mut parsed = Vec::with_capacity(list.len());
            for field in list {
                parsed.push(parse_safe_dot_path(field)?);
            }
            Ok(Some(parsed))
        }
    }
}

fn project_row(row: &Value, fields: Option<&[Vec<String>]>) -> Value {
    let Some(field_paths) = fields else {
        return row.clone();
    };
    if !matches!(row, Value::Object(_)) {
        return row.clone();
    }
    let mut projected = Map::new();
    for segments in field_paths {
        if let Some(val) = read_dot_path(row, segments) {
            set_dot_path(&mut projected, segments, val.clone());
        }
    }
    Value::Object(projected)
}

struct CompiledFilter {
    path: Vec<String>,
    op: JsonlFilterOp,
    value: Option<Value>,
}

fn value_to_js_contains_needle(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn matches_filter(row: &Value, filter: &CompiledFilter) -> bool {
    let resolved = read_dot_path(row, &filter.path);
    match filter.op {
        JsonlFilterOp::Exists => resolved.is_some_and(|v| !v.is_null()),
        JsonlFilterOp::Eq => {
            let expected = filter.value.as_ref().unwrap_or(&Value::Null);
            resolved.is_some_and(|v| json_values_equal(v, expected))
        }
        JsonlFilterOp::Neq => {
            let expected = filter.value.as_ref().unwrap_or(&Value::Null);
            resolved.is_none_or(|v| !json_values_equal(v, expected))
        }
        JsonlFilterOp::Contains => {
            let Some(actual) = resolved else {
                return false;
            };
            match actual {
                Value::String(s) => {
                    let needle = value_to_js_contains_needle(filter.value.as_ref());
                    s.contains(&needle)
                }
                Value::Array(items) => filter
                    .value
                    .as_ref()
                    .is_some_and(|target| items.iter().any(|item| json_values_equal(item, target))),
                _ => false,
            }
        }
        JsonlFilterOp::In => {
            let Some(actual) = resolved else {
                return false;
            };
            matches!(
                filter.value.as_ref(),
                Some(Value::Array(choices)) if choices.iter().any(|c| json_values_equal(c, actual))
            )
        }
        JsonlFilterOp::Gt => match (
            resolved.and_then(Value::as_f64),
            filter.value.as_ref().and_then(Value::as_f64),
        ) {
            (Some(l), Some(r)) => l > r,
            _ => false,
        },
        JsonlFilterOp::Gte => match (
            resolved.and_then(Value::as_f64),
            filter.value.as_ref().and_then(Value::as_f64),
        ) {
            (Some(l), Some(r)) => l >= r,
            _ => false,
        },
        JsonlFilterOp::Lt => match (
            resolved.and_then(Value::as_f64),
            filter.value.as_ref().and_then(Value::as_f64),
        ) {
            (Some(l), Some(r)) => l < r,
            _ => false,
        },
        JsonlFilterOp::Lte => match (
            resolved.and_then(Value::as_f64),
            filter.value.as_ref().and_then(Value::as_f64),
        ) {
            (Some(l), Some(r)) => l <= r,
            _ => false,
        },
    }
}

pub fn query_jsonl_stream<R: BufRead>(
    mut reader: R,
    query: &JsonlQuery,
) -> Result<JsonlPage, FormatError> {
    let mut compiled_filters = Vec::with_capacity(query.filters.len() + query.where_eq.len());
    for filter in &query.filters {
        compiled_filters.push(CompiledFilter {
            path: parse_safe_dot_path(&filter.field)?,
            op: filter.op,
            value: filter.value.clone(),
        });
    }
    for (field, val) in &query.where_eq {
        compiled_filters.push(CompiledFilter {
            path: parse_safe_dot_path(field)?,
            op: JsonlFilterOp::Eq,
            value: Some(val.clone()),
        });
    }
    let parsed_fields = parse_projection_fields(query.fields.as_deref())?;

    let mut total_rows = 0usize;
    let mut matched_rows = 0usize;
    let mut page_rows = Vec::with_capacity(query.limit.min(512));
    let mut line_buf = Vec::with_capacity(4096);

    loop {
        line_buf.clear();
        let read_bytes = reader.read_until(b'\n', &mut line_buf)?;
        if read_bytes == 0 {
            break;
        }
        if !line_buf.iter().any(|b| !b.is_ascii_whitespace()) {
            continue;
        }
        total_rows += 1;
        let row = parse_jsonl_line(&line_buf, total_rows)?;
        if compiled_filters.iter().all(|f| matches_filter(&row, f)) {
            if matched_rows >= query.offset && page_rows.len() < query.limit {
                page_rows.push(project_row(&row, parsed_fields.as_deref()));
            }
            matched_rows += 1;
        }
    }

    Ok(JsonlPage {
        total_rows,
        matched_rows,
        offset: query.offset,
        limit: query.limit,
        rows: page_rows,
    })
}

fn classify_value_type(value: &Value) -> JsonlColumnType {
    match value {
        Value::Null => JsonlColumnType::Null,
        Value::Bool(_) => JsonlColumnType::Boolean,
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                JsonlColumnType::Integer
            } else {
                JsonlColumnType::Number
            }
        }
        Value::String(_) => JsonlColumnType::String,
        Value::Array(_) => JsonlColumnType::Array,
        Value::Object(_) => JsonlColumnType::Object,
    }
}

fn merge_column_type(existing: JsonlColumnType, next: JsonlColumnType) -> JsonlColumnType {
    if existing == next {
        return existing;
    }
    if existing == JsonlColumnType::Null {
        return next;
    }
    if next == JsonlColumnType::Null {
        return existing;
    }
    match (existing, next) {
        (JsonlColumnType::Integer, JsonlColumnType::Number)
        | (JsonlColumnType::Number, JsonlColumnType::Integer) => JsonlColumnType::Number,
        _ => JsonlColumnType::Mixed,
    }
}

pub fn sniff_jsonl_schema<R: BufRead>(
    mut reader: R,
    sample_limit: Option<usize>,
) -> Result<JsonlSchema, FormatError> {
    let max_samples = sample_limit.unwrap_or(usize::MAX);
    let mut columns: Vec<JsonlColumnSchema> = Vec::new();
    let mut column_index: HashMap<String, usize> = HashMap::new();
    let mut sampled_rows = 0usize;
    let mut line_buf = Vec::with_capacity(4096);

    while sampled_rows < max_samples {
        line_buf.clear();
        let read_bytes = reader.read_until(b'\n', &mut line_buf)?;
        if read_bytes == 0 {
            break;
        }
        if !line_buf.iter().any(|b| !b.is_ascii_whitespace()) {
            continue;
        }
        sampled_rows += 1;
        let row = parse_jsonl_line(&line_buf, sampled_rows)?;
        if let Value::Object(map) = row {
            for (key, val) in map {
                let val_type = classify_value_type(&val);
                let is_null = val.is_null();
                if let Some(&idx) = column_index.get(&key) {
                    let col = &mut columns[idx];
                    col.inferred_type = merge_column_type(col.inferred_type, val_type);
                    if is_null {
                        col.nullable = true;
                    } else {
                        col.non_null_count += 1;
                    }
                    col.total_seen += 1;
                } else {
                    let idx = columns.len();
                    column_index.insert(key.clone(), idx);
                    columns.push(JsonlColumnSchema {
                        name: key,
                        inferred_type: val_type,
                        nullable: is_null || sampled_rows > 1,
                        non_null_count: usize::from(!is_null),
                        total_seen: 1,
                    });
                }
            }
            for col in &mut columns {
                if col.total_seen < sampled_rows {
                    col.nullable = true;
                }
            }
        }
    }

    Ok(JsonlSchema {
        sampled_rows,
        columns,
    })
}

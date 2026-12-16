use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor};

use serde_json::{Map, Value};
use typica_formats::{
    ExtractedLink, JsonlFilter, JsonlFilterOp, JsonlIndex, JsonlPage, JsonlQuery, XmlNode,
    XmlNodeSummary, XmlQueryMatch, evaluate_jsonpath, extract_links_from_text, format_json,
    parse_xml_document, query_jsonl_stream, query_xml_nodes, sniff_jsonl_schema, validate_json,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredViewerMode {
    Tree,
    Source,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonValueKind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonTreeNode {
    pub id: String,
    pub key: String,
    pub value_kind: JsonValueKind,
    pub summary: String,
    pub raw_scalar: Option<String>,
    pub children: Vec<JsonTreeNode>,
}

#[derive(Debug, Clone)]
pub struct JsonTreeModel {
    pub mode: StructuredViewerMode,
    pub is_valid: bool,
    pub validation_error: Option<String>,
    pub jsonpath_query: String,
    pub jsonpath_result: String,
    pub jsonpath_error: Option<String>,
    pub roots: Vec<JsonTreeNode>,
    pub expanded_ids: HashSet<String>,
}

impl Default for JsonTreeModel {
    fn default() -> Self {
        let mut expanded_ids = HashSet::new();
        expanded_ids.insert("$".to_string());
        Self {
            mode: StructuredViewerMode::Tree,
            is_valid: true,
            validation_error: None,
            jsonpath_query: "$".to_string(),
            jsonpath_result: String::new(),
            jsonpath_error: None,
            roots: Vec::new(),
            expanded_ids,
        }
    }
}

impl JsonTreeModel {
    pub fn load(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.is_valid = true;
            self.validation_error = None;
            self.roots.clear();
            self.jsonpath_result.clear();
            self.jsonpath_error = None;
            return;
        }
        match validate_json(trimmed) {
            Ok(value) => {
                self.roots = vec![Self::build_node("$", "$", &value)];
                self.is_valid = true;
                self.validation_error = None;
                if self.expanded_ids.is_empty() {
                    self.expanded_ids.insert("$".to_string());
                }
                self.evaluate_query(trimmed);
            }
            Err(err) => {
                self.is_valid = false;
                self.validation_error = Some(err.to_string());
                self.roots.clear();
                self.jsonpath_result.clear();
            }
        }
    }

    pub fn format_source(&mut self, text: &str, pretty: bool) -> Option<String> {
        match format_json(text, pretty) {
            Ok(formatted) => {
                self.is_valid = true;
                self.validation_error = None;
                Some(formatted)
            }
            Err(err) => {
                self.is_valid = false;
                self.validation_error = Some(err.to_string());
                None
            }
        }
    }

    pub fn evaluate_query(&mut self, text: &str) {
        let path = self.jsonpath_query.trim();
        let trimmed = text.trim();
        if path.is_empty() || trimmed.is_empty() {
            self.jsonpath_result.clear();
            self.jsonpath_error = None;
            return;
        }
        match validate_json(trimmed).and_then(|val| evaluate_jsonpath(&val, path)) {
            Ok(matches) => {
                let output = if matches.len() == 1 {
                    serde_json::to_string_pretty(&matches[0])
                } else {
                    serde_json::to_string_pretty(&matches)
                };
                self.jsonpath_result = output.unwrap_or_default();
                self.jsonpath_error = None;
            }
            Err(err) => {
                self.jsonpath_result.clear();
                self.jsonpath_error = Some(err.to_string());
            }
        }
    }

    pub fn toggle_node(&mut self, id: &str) {
        if !self.expanded_ids.remove(id) {
            self.expanded_ids.insert(id.to_string());
        }
    }

    pub fn expand_all(&mut self) {
        let mut ids = HashSet::new();
        fn collect(nodes: &[JsonTreeNode], out: &mut HashSet<String>) {
            for node in nodes {
                if !node.children.is_empty() {
                    out.insert(node.id.clone());
                    collect(&node.children, out);
                }
            }
        }
        collect(&self.roots, &mut ids);
        self.expanded_ids = ids;
    }

    pub fn collapse_all(&mut self) {
        self.expanded_ids.clear();
        self.expanded_ids.insert("$".to_string());
    }

    fn build_node(key: &str, path: &str, value: &Value) -> JsonTreeNode {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let children: Vec<JsonTreeNode> = keys
                    .into_iter()
                    .map(|k| {
                        let child_path = format!("{path}.{k}");
                        Self::build_node(k, &child_path, &map[k])
                    })
                    .collect();
                let noun = if children.len() == 1 { "key" } else { "keys" };
                JsonTreeNode {
                    id: path.to_string(),
                    key: key.to_string(),
                    value_kind: JsonValueKind::Object,
                    summary: format!("{{{} {noun}}}", children.len()),
                    raw_scalar: None,
                    children,
                }
            }
            Value::Array(items) => {
                let children: Vec<JsonTreeNode> = items
                    .iter()
                    .enumerate()
                    .map(|(idx, el)| {
                        let child_key = format!("[{idx}]");
                        let child_path = format!("{path}[{idx}]");
                        Self::build_node(&child_key, &child_path, el)
                    })
                    .collect();
                let noun = if children.len() == 1 { "item" } else { "items" };
                JsonTreeNode {
                    id: path.to_string(),
                    key: key.to_string(),
                    value_kind: JsonValueKind::Array,
                    summary: format!("[{} {noun}]", children.len()),
                    raw_scalar: None,
                    children,
                }
            }
            Value::String(s) => JsonTreeNode {
                id: path.to_string(),
                key: key.to_string(),
                value_kind: JsonValueKind::String,
                summary: format!("\"{s}\""),
                raw_scalar: Some(s.clone()),
                children: Vec::new(),
            },
            Value::Number(n) => {
                let s = n.to_string();
                JsonTreeNode {
                    id: path.to_string(),
                    key: key.to_string(),
                    value_kind: JsonValueKind::Number,
                    summary: s.clone(),
                    raw_scalar: Some(s),
                    children: Vec::new(),
                }
            }
            Value::Bool(b) => {
                let s = if *b { "true" } else { "false" }.to_string();
                JsonTreeNode {
                    id: path.to_string(),
                    key: key.to_string(),
                    value_kind: JsonValueKind::Bool,
                    summary: s.clone(),
                    raw_scalar: Some(s),
                    children: Vec::new(),
                }
            }
            Value::Null => JsonTreeNode {
                id: path.to_string(),
                key: key.to_string(),
                value_kind: JsonValueKind::Null,
                summary: "null".to_string(),
                raw_scalar: Some("null".to_string()),
                children: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlViewerMode {
    Tree,
    Source,
    SvgPreview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlTreeNode {
    pub id: String,
    pub tag: String,
    pub attributes: BTreeMap<String, String>,
    pub text: String,
    pub children: Vec<XmlTreeNode>,
}

#[derive(Debug, Clone)]
pub struct XmlTreeModel {
    pub mode: XmlViewerMode,
    pub root: Option<XmlTreeNode>,
    pub parse_error: Option<String>,
    pub xpath_query: String,
    pub xpath_results: Vec<String>,
    pub xpath_summaries: Vec<XmlNodeSummary>,
    pub xpath_error: Option<String>,
    pub expanded_ids: HashSet<String>,
    pub is_svg: bool,
    pub sanitized_svg: Option<String>,
}

impl Default for XmlTreeModel {
    fn default() -> Self {
        Self {
            mode: XmlViewerMode::Tree,
            root: None,
            parse_error: None,
            xpath_query: "//*".to_string(),
            xpath_results: Vec::new(),
            xpath_summaries: Vec::new(),
            xpath_error: None,
            expanded_ids: HashSet::new(),
            is_svg: false,
            sanitized_svg: None,
        }
    }
}

impl XmlTreeModel {
    pub fn load(&mut self, text: &str, mime_type: &str) {
        let trimmed = text.trim();
        let mime_is_svg = mime_type.to_ascii_lowercase().contains("svg");
        if trimmed.is_empty() {
            self.root = None;
            self.parse_error = None;
            self.xpath_results.clear();
            self.xpath_summaries.clear();
            self.xpath_error = None;
            self.is_svg = mime_is_svg;
            self.sanitized_svg = None;
            return;
        }
        match parse_xml_document(trimmed) {
            Ok(doc) => {
                let root = Self::convert_node("", 0, &doc);
                self.is_svg = mime_is_svg || root.tag.eq_ignore_ascii_case("svg");
                if !self.is_svg && self.mode == XmlViewerMode::SvgPreview {
                    self.mode = XmlViewerMode::Tree;
                }
                if self.expanded_ids.is_empty() {
                    self.expanded_ids.insert(root.id.clone());
                }
                self.sanitized_svg = if self.is_svg {
                    Some(HtmlSanitizer::sanitize_svg(trimmed))
                } else {
                    None
                };
                self.root = Some(root);
                self.parse_error = None;
                self.evaluate_xpath(trimmed);
            }
            Err(err) => {
                self.root = None;
                self.parse_error = Some(err.to_string());
                self.xpath_results.clear();
                self.xpath_summaries.clear();
                self.is_svg = mime_is_svg;
                self.sanitized_svg = None;
            }
        }
    }

    pub fn evaluate_xpath(&mut self, text: &str) {
        let query = self.xpath_query.trim();
        let trimmed = text.trim();
        if query.is_empty() || trimmed.is_empty() {
            self.xpath_results.clear();
            self.xpath_summaries.clear();
            self.xpath_error = None;
            return;
        }
        match query_xml_nodes(trimmed, query) {
            Ok(matches) => {
                let mut results = Vec::with_capacity(matches.len());
                let mut summaries = Vec::new();
                for m in matches {
                    match m {
                        XmlQueryMatch::Text(s) => results.push(s),
                        XmlQueryMatch::Node(summary) => {
                            let label = if summary.text.is_empty() {
                                format!("<{}> ({} children)", summary.tag, summary.children_count)
                            } else {
                                format!("<{}>: {}", summary.tag, summary.text)
                            };
                            results.push(label);
                            summaries.push(summary);
                        }
                    }
                }
                self.xpath_results = results;
                self.xpath_summaries = summaries;
                self.xpath_error = None;
            }
            Err(err) => {
                self.xpath_results.clear();
                self.xpath_summaries.clear();
                self.xpath_error = Some(err.to_string());
            }
        }
    }

    pub fn toggle_node(&mut self, id: &str) {
        if !self.expanded_ids.remove(id) {
            self.expanded_ids.insert(id.to_string());
        }
    }

    pub fn expand_all(&mut self) {
        let mut ids = HashSet::new();
        fn collect(node: &XmlTreeNode, out: &mut HashSet<String>) {
            if !node.children.is_empty() {
                out.insert(node.id.clone());
                for c in &node.children {
                    collect(c, out);
                }
            }
        }
        if let Some(root) = &self.root {
            collect(root, &mut ids);
        }
        self.expanded_ids = ids;
    }

    pub fn collapse_all(&mut self) {
        self.expanded_ids.clear();
        if let Some(root) = &self.root {
            self.expanded_ids.insert(root.id.clone());
        }
    }

    fn convert_node(parent_path: &str, sibling_idx: usize, node: &XmlNode) -> XmlTreeNode {
        let id = format!("{parent_path}/{}[{sibling_idx}]", node.tag);
        let children = node
            .children
            .iter()
            .enumerate()
            .map(|(idx, child)| Self::convert_node(&id, idx, child))
            .collect();
        XmlTreeNode {
            id,
            tag: node.tag.clone(),
            attributes: node.attributes.clone(),
            text: node.text.clone(),
            children,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonlViewerMode {
    Table,
    Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonlFilterOperator {
    Eq,
    Neq,
    Contains,
    Gt,
    Gte,
    Lt,
    Lte,
    Exists,
}

impl JsonlFilterOperator {
    pub fn all() -> &'static [Self] {
        &[
            Self::Eq,
            Self::Neq,
            Self::Contains,
            Self::Gt,
            Self::Gte,
            Self::Lt,
            Self::Lte,
            Self::Exists,
        ]
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Neq => "!=",
            Self::Contains => "contains",
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Exists => "exists",
        }
    }

    fn to_format_op(self) -> JsonlFilterOp {
        match self {
            Self::Eq => JsonlFilterOp::Eq,
            Self::Neq => JsonlFilterOp::Neq,
            Self::Contains => JsonlFilterOp::Contains,
            Self::Gt => JsonlFilterOp::Gt,
            Self::Gte => JsonlFilterOp::Gte,
            Self::Lt => JsonlFilterOp::Lt,
            Self::Lte => JsonlFilterOp::Lte,
            Self::Exists => JsonlFilterOp::Exists,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlColumnDescriptor {
    pub name: String,
    pub field_type: String,
    pub nullable: bool,
    pub present_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlViewportRow {
    pub row_index: usize,
    pub raw_json: String,
    pub cells: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct JsonlTableModel {
    pub mode: JsonlViewerMode,
    pub page_size: usize,
    pub offset: usize,
    pub total_rows: usize,
    pub matched_rows: usize,
    pub columns: Vec<JsonlColumnDescriptor>,
    pub rows: Vec<JsonlViewportRow>,
    pub error_message: Option<String>,
    pub filter_field: String,
    pub filter_operator: JsonlFilterOperator,
    pub filter_value: String,
    pub projected_fields: Vec<String>,
    inline_text: String,
    active_file_path: Option<String>,
    line_index: Option<JsonlIndex>,
}

impl Default for JsonlTableModel {
    fn default() -> Self {
        Self::new(50)
    }
}

impl JsonlTableModel {
    pub fn new(page_size: usize) -> Self {
        Self {
            mode: JsonlViewerMode::Table,
            page_size: page_size.max(1),
            offset: 0,
            total_rows: 0,
            matched_rows: 0,
            columns: Vec::new(),
            rows: Vec::new(),
            error_message: None,
            filter_field: String::new(),
            filter_operator: JsonlFilterOperator::Eq,
            filter_value: String::new(),
            projected_fields: Vec::new(),
            inline_text: String::new(),
            active_file_path: None,
            line_index: None,
        }
    }

    pub fn is_file_backed(&self) -> bool {
        self.active_file_path.is_some()
    }

    pub fn current_page(&self) -> usize {
        (self.offset / self.page_size.max(1)) + 1
    }

    pub fn total_pages(&self) -> usize {
        if self.matched_rows == 0 {
            1
        } else {
            self.matched_rows.div_ceil(self.page_size.max(1))
        }
    }

    pub fn can_go_previous(&self) -> bool {
        self.offset > 0
    }

    pub fn can_go_next(&self) -> bool {
        self.offset + self.page_size < self.matched_rows
    }

    pub fn index_checkpoint_count(&self) -> usize {
        self.line_index
            .as_ref()
            .map_or(0, JsonlIndex::checkpoint_count)
    }

    pub fn displayed_columns(&self) -> Vec<String> {
        if !self.projected_fields.is_empty() {
            return self.projected_fields.clone();
        }
        if !self.columns.is_empty() {
            return self.columns.iter().map(|c| c.name.clone()).collect();
        }
        let mut seen = BTreeSet::new();
        for row in &self.rows {
            for k in row.cells.keys() {
                seen.insert(k.clone());
            }
        }
        seen.into_iter().collect()
    }

    pub fn load_inline(&mut self, text: &str) {
        self.inline_text = text.to_string();
        self.active_file_path = None;
        self.columns.clear();
        self.offset = 0;
        self.line_index = JsonlIndex::build_with_stride(Cursor::new(text.as_bytes()), 32).ok();
        if let Ok(schema) = sniff_jsonl_schema(Cursor::new(text.as_bytes()), Some(200)) {
            self.columns = schema
                .columns
                .into_iter()
                .map(|c| JsonlColumnDescriptor {
                    name: c.name,
                    field_type: format!("{:?}", c.inferred_type).to_ascii_lowercase(),
                    nullable: c.nullable,
                    present_count: c.non_null_count,
                })
                .collect();
        }
        self.reload_viewport();
    }

    pub fn load_file(&mut self, path: &str) {
        self.active_file_path = Some(path.to_string());
        self.inline_text.clear();
        self.columns.clear();
        self.offset = 0;
        self.line_index = File::open(path)
            .ok()
            .and_then(|f| JsonlIndex::build_with_stride(BufReader::new(f), 64).ok());
        if let Ok(f) = File::open(path)
            && let Ok(schema) = sniff_jsonl_schema(BufReader::new(f), Some(200))
        {
            self.columns = schema
                .columns
                .into_iter()
                .map(|c| JsonlColumnDescriptor {
                    name: c.name,
                    field_type: format!("{:?}", c.inferred_type).to_ascii_lowercase(),
                    nullable: c.nullable,
                    present_count: c.non_null_count,
                })
                .collect();
        }
        self.reload_viewport();
    }

    pub fn next_page(&mut self) {
        if self.can_go_next() {
            self.offset += self.page_size;
            self.reload_viewport();
        }
    }

    pub fn previous_page(&mut self) {
        if self.can_go_previous() {
            self.offset = self.offset.saturating_sub(self.page_size);
            self.reload_viewport();
        }
    }

    pub fn go_to_page(&mut self, page: usize) {
        let clamped = page.clamp(1, self.total_pages());
        self.offset = (clamped - 1) * self.page_size;
        self.reload_viewport();
    }

    pub fn apply_filter(
        &mut self,
        field: &str,
        op: JsonlFilterOperator,
        value: &str,
        projected_fields: &[String],
    ) {
        self.filter_field = field.to_string();
        self.filter_operator = op;
        self.filter_value = value.to_string();
        self.projected_fields = projected_fields
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.offset = 0;
        self.reload_viewport();
    }

    pub fn clear_filter(&mut self) {
        self.filter_field.clear();
        self.filter_operator = JsonlFilterOperator::Eq;
        self.filter_value.clear();
        self.projected_fields.clear();
        self.offset = 0;
        self.reload_viewport();
    }

    pub fn reload_viewport(&mut self) {
        let trimmed_field = self.filter_field.trim().to_string();
        let has_filter = !trimmed_field.is_empty();
        let fields_opt = if self.projected_fields.is_empty() {
            None
        } else {
            Some(self.projected_fields.clone())
        };

        let page_res = if let Some(path) = self.active_file_path.as_deref() {
            if !has_filter && let Some(index) = self.line_index.as_ref() {
                File::open(path)
                    .map_err(|e| typica_formats::FormatError::Io(e.to_string()))
                    .and_then(|file| {
                        let mut reader = BufReader::new(file);
                        index.read_viewport(
                            &mut reader,
                            self.offset,
                            self.page_size,
                            fields_opt.as_deref(),
                        )
                    })
            } else {
                File::open(path)
                    .map_err(|e| typica_formats::FormatError::Io(e.to_string()))
                    .and_then(|file| {
                        let query = self.build_query(&trimmed_field, fields_opt.clone());
                        query_jsonl_stream(BufReader::new(file), &query)
                    })
            }
        } else {
            if self.inline_text.trim().is_empty() {
                self.total_rows = 0;
                self.matched_rows = 0;
                self.rows.clear();
                self.error_message = None;
                return;
            }
            if !has_filter && let Some(index) = self.line_index.as_ref() {
                let mut cursor = Cursor::new(self.inline_text.as_bytes());
                index.read_viewport(
                    &mut cursor,
                    self.offset,
                    self.page_size,
                    fields_opt.as_deref(),
                )
            } else {
                let query = self.build_query(&trimmed_field, fields_opt);
                query_jsonl_stream(Cursor::new(self.inline_text.as_bytes()), &query)
            }
        };

        match page_res {
            Ok(page) => self.apply_page(page),
            Err(err) => {
                self.total_rows = 0;
                self.matched_rows = 0;
                self.rows.clear();
                self.error_message = Some(err.to_string());
            }
        }
    }

    fn build_query(&self, trimmed_field: &str, fields: Option<Vec<String>>) -> JsonlQuery {
        let mut filters = Vec::new();
        if !trimmed_field.is_empty() {
            let value = if self.filter_operator == JsonlFilterOperator::Exists {
                None
            } else {
                Some(parse_filter_value_literal(&self.filter_value))
            };
            filters.push(JsonlFilter {
                field: trimmed_field.to_string(),
                op: self.filter_operator.to_format_op(),
                value,
            });
        }
        JsonlQuery {
            fields,
            filters,
            where_eq: BTreeMap::new(),
            offset: self.offset,
            limit: self.page_size,
        }
    }

    fn apply_page(&mut self, page: JsonlPage) {
        self.total_rows = page.total_rows;
        self.matched_rows = page.matched_rows;
        self.rows = page
            .rows
            .into_iter()
            .enumerate()
            .map(|(idx, value)| {
                let row_index = page.offset + idx + 1;
                let raw_json = serde_json::to_string(&value).unwrap_or_default();
                let mut cells = BTreeMap::new();
                flatten_json_cells(&value, "", &mut cells);
                JsonlViewportRow {
                    row_index,
                    raw_json,
                    cells,
                }
            })
            .collect();
        self.error_message = None;
    }

    pub fn read_file_lines_sample(path: &str, max_lines: usize) -> Vec<String> {
        let Ok(file) = File::open(path) else {
            return Vec::new();
        };
        let reader = BufReader::new(file);
        reader
            .lines()
            .map_while(Result::ok)
            .filter(|l| !l.trim().is_empty())
            .take(max_lines)
            .collect()
    }
}

fn parse_filter_value_literal(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if trimmed.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Value::Number(i.into());
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && let Some(n) = serde_json::Number::from_f64(f)
    {
        return Value::Number(n);
    }
    Value::String(trimmed.to_string())
}

fn flatten_json_cells(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let next_key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_json_cells(v, &next_key, out);
            }
        }
        Value::Null => {
            let key = if prefix.is_empty() { "value" } else { prefix };
            out.insert(key.to_string(), "null".to_string());
        }
        Value::Bool(b) => {
            let key = if prefix.is_empty() { "value" } else { prefix };
            out.insert(key.to_string(), b.to_string());
        }
        Value::Number(n) => {
            let key = if prefix.is_empty() { "value" } else { prefix };
            out.insert(key.to_string(), n.to_string());
        }
        Value::String(s) => {
            let key = if prefix.is_empty() { "value" } else { prefix };
            out.insert(key.to_string(), s.clone());
        }
        Value::Array(_) => {
            let key = if prefix.is_empty() { "value" } else { prefix };
            out.insert(key.to_string(), value.to_string());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlViewerMode {
    Preview,
    Source,
    Split,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlBlockKind {
    Heading(u8),
    Paragraph,
    Code,
    Quote,
    ListItem,
    Link { href: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlPreviewBlock {
    pub kind: HtmlBlockKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedHtmlResult {
    pub sanitized_html: String,
    pub plain_preview: String,
    pub blocks: Vec<HtmlPreviewBlock>,
    pub stripped_elements: usize,
    pub stripped_attributes: usize,
}

pub struct HtmlSanitizer;

impl HtmlSanitizer {
    pub fn sanitize(raw: &str) -> SanitizedHtmlResult {
        let mut stripped_elements = 0usize;
        let mut stripped_attributes = 0usize;
        let mut out = String::with_capacity(raw.len());
        let mut pos = 0usize;
        let bytes = raw.as_bytes();

        while pos < bytes.len() {
            let Some(lt_rel) = raw[pos..].find('<') else {
                out.push_str(&raw[pos..]);
                break;
            };
            let lt_pos = pos + lt_rel;
            out.push_str(&raw[pos..lt_pos]);

            if raw[lt_pos..].starts_with("<!--") {
                if let Some(end_rel) = raw[lt_pos + 4..].find("-->") {
                    pos = lt_pos + 4 + end_rel + 3;
                } else {
                    pos = bytes.len();
                }
                stripped_elements += 1;
                continue;
            }

            let Some(gt_rel) = find_html_tag_end(&raw[lt_pos..]) else {
                out.push_str(&raw[lt_pos..]);
                break;
            };
            let gt_pos = lt_pos + gt_rel;
            let inside = raw[lt_pos + 1..gt_pos].trim();
            let (is_closing, body) = if let Some(rest) = inside.strip_prefix('/') {
                (true, rest.trim())
            } else {
                (false, inside)
            };

            let tag_name = body
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();

            if Self::is_blocked_container_tag(&tag_name) {
                stripped_elements += 1;
                if !is_closing {
                    let close_pat = format!("</{tag_name}");
                    if let Some(close_rel) = raw[gt_pos + 1..].to_ascii_lowercase().find(&close_pat)
                    {
                        let close_start = gt_pos + 1 + close_rel;
                        if let Some(close_gt) = find_html_tag_end(&raw[close_start..]) {
                            pos = close_start + close_gt + 1;
                            continue;
                        }
                    }
                }
                pos = gt_pos + 1;
                continue;
            }

            if Self::is_blocked_void_tag(&tag_name) {
                stripped_elements += 1;
                pos = gt_pos + 1;
                continue;
            }

            if tag_name == "meta" && body.to_ascii_lowercase().contains("refresh") {
                stripped_elements += 1;
                pos = gt_pos + 1;
                continue;
            }

            if is_closing {
                out.push_str(&format!("</{tag_name}>"));
            } else {
                let (sanitized_tag, removed) = sanitize_open_tag(body);
                stripped_attributes += removed;
                out.push_str(&sanitized_tag);
            }
            pos = gt_pos + 1;
        }

        let blocks = extract_html_preview_blocks(&out);
        let plain_preview = blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");

        SanitizedHtmlResult {
            sanitized_html: out,
            plain_preview,
            blocks,
            stripped_elements,
            stripped_attributes,
        }
    }

    pub fn sanitize_svg(raw: &str) -> String {
        Self::sanitize(raw).sanitized_html
    }

    fn is_blocked_container_tag(tag: &str) -> bool {
        matches!(
            tag,
            "script" | "style" | "iframe" | "object" | "embed" | "applet" | "frame" | "frameset"
        )
    }

    fn is_blocked_void_tag(tag: &str) -> bool {
        matches!(tag, "base" | "link")
    }
}

fn find_html_tag_end(slice: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in slice.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

fn sanitize_open_tag(body: &str) -> (String, usize) {
    let self_closing = body.trim_end().ends_with('/');
    let trimmed = if self_closing {
        body.trim_end().strip_suffix('/').unwrap_or(body).trim()
    } else {
        body.trim()
    };

    let mut name_end = trimmed.len();
    for (idx, ch) in trimmed.char_indices() {
        if ch.is_ascii_whitespace() {
            name_end = idx;
            break;
        }
    }
    let tag_name = trimmed[..name_end].to_ascii_lowercase();
    let rest = &trimmed[name_end..];
    let attrs = parse_html_attributes(rest);
    let mut kept = Vec::new();
    let mut stripped = 0usize;

    for (name, val) in attrs {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("on") || matches!(lower.as_str(), "srcdoc" | "formaction" | "style") {
            stripped += 1;
            continue;
        }
        if matches!(
            lower.as_str(),
            "href" | "src" | "xlink:href" | "action" | "poster"
        ) && !is_safe_html_url(&val)
        {
            stripped += 1;
            continue;
        }
        kept.push((lower, val));
    }

    let mut result = format!("<{tag_name}");
    for (k, v) in kept {
        let escaped = v.replace('"', "&quot;");
        result.push_str(&format!(" {k}=\"{escaped}\""));
    }
    if self_closing {
        result.push_str(" />");
    } else {
        result.push('>');
    }
    (result, stripped)
}

fn parse_html_attributes(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = raw[name_start..i].trim().to_string();
        if name.is_empty() {
            break;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            out.push((name, String::new()));
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            out.push((name, String::new()));
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let val_slice = &raw[v_start..i];
            if i < bytes.len() {
                i += 1;
            }
            val_slice.to_string()
        } else {
            let v_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            raw[v_start..i].to_string()
        };
        out.push((name, val));
    }
    out
}

fn is_safe_html_url(raw: &str) -> bool {
    let normalized: String = raw
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    if normalized.starts_with('#') || normalized.starts_with('/') {
        return !normalized.starts_with("//");
    }
    if normalized.starts_with("http://")
        || normalized.starts_with("https://")
        || normalized.starts_with("mailto:")
    {
        return true;
    }
    if normalized.starts_with("data:image/png;base64,")
        || normalized.starts_with("data:image/jpeg;base64,")
        || normalized.starts_with("data:image/webp;base64,")
        || normalized.starts_with("data:image/gif;base64,")
    {
        return true;
    }
    !normalized.contains(':')
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    decode_html_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_html_preview_blocks(sanitized_html: &str) -> Vec<HtmlPreviewBlock> {
    let mut blocks = Vec::new();
    let lower = sanitized_html.to_ascii_lowercase();
    let mut pos = 0usize;

    let block_tags = [
        ("h1", HtmlBlockKind::Heading(1)),
        ("h2", HtmlBlockKind::Heading(2)),
        ("h3", HtmlBlockKind::Heading(3)),
        ("h4", HtmlBlockKind::Heading(4)),
        ("h5", HtmlBlockKind::Heading(5)),
        ("h6", HtmlBlockKind::Heading(6)),
        ("pre", HtmlBlockKind::Code),
        ("blockquote", HtmlBlockKind::Quote),
        ("li", HtmlBlockKind::ListItem),
        ("p", HtmlBlockKind::Paragraph),
    ];

    while pos < sanitized_html.len() {
        let mut next_match: Option<(usize, &str, HtmlBlockKind)> = None;
        for (tag, kind) in &block_tags {
            let pat = format!("<{tag}");
            if let Some(rel) = lower[pos..].find(&pat) {
                let after = pos + rel + pat.len();
                let valid_delim = lower[after..]
                    .chars()
                    .next()
                    .is_some_and(|c| c == '>' || c.is_ascii_whitespace());
                if valid_delim && next_match.as_ref().is_none_or(|m| pos + rel < m.0) {
                    next_match = Some((pos + rel, *tag, kind.clone()));
                }
            }
        }

        let Some((tag_start, tag, kind)) = next_match else {
            let tail = strip_html_tags(&sanitized_html[pos..]);
            if !tail.is_empty() {
                blocks.push(HtmlPreviewBlock {
                    kind: HtmlBlockKind::Paragraph,
                    text: tail,
                });
            }
            break;
        };

        if tag_start > pos {
            let lead = strip_html_tags(&sanitized_html[pos..tag_start]);
            if !lead.is_empty() {
                blocks.push(HtmlPreviewBlock {
                    kind: HtmlBlockKind::Paragraph,
                    text: lead,
                });
            }
        }

        let Some(gt_rel) = find_html_tag_end(&sanitized_html[tag_start..]) else {
            break;
        };
        let inner_start = tag_start + gt_rel + 1;
        let close_pat = format!("</{tag}>");
        let inner_end = lower[inner_start..]
            .find(&close_pat)
            .map(|rel| inner_start + rel)
            .unwrap_or(sanitized_html.len());
        let text = strip_html_tags(&sanitized_html[inner_start..inner_end]);
        if !text.is_empty() {
            blocks.push(HtmlPreviewBlock { kind, text });
        }
        pos = if inner_end + close_pat.len() <= sanitized_html.len()
            && lower[inner_end..].starts_with(&close_pat)
        {
            inner_end + close_pat.len()
        } else {
            inner_end
        };
    }

    if blocks.is_empty() {
        let fallback = strip_html_tags(sanitized_html);
        if !fallback.is_empty() {
            blocks.push(HtmlPreviewBlock {
                kind: HtmlBlockKind::Paragraph,
                text: fallback,
            });
        }
    }
    blocks
}

#[derive(Debug, Clone)]
pub struct HtmlViewerModel {
    pub mode: HtmlViewerMode,
    pub sanitized_html: String,
    pub plain_preview: String,
    pub blocks: Vec<HtmlPreviewBlock>,
    pub stripped_elements: usize,
    pub stripped_attributes: usize,
}

impl Default for HtmlViewerModel {
    fn default() -> Self {
        Self {
            mode: HtmlViewerMode::Preview,
            sanitized_html: String::new(),
            plain_preview: String::new(),
            blocks: Vec::new(),
            stripped_elements: 0,
            stripped_attributes: 0,
        }
    }
}

impl HtmlViewerModel {
    pub fn load(&mut self, source: &str) {
        let res = HtmlSanitizer::sanitize(source);
        self.sanitized_html = res.sanitized_html;
        self.plain_preview = res.plain_preview;
        self.blocks = res.blocks;
        self.stripped_elements = res.stripped_elements;
        self.stripped_attributes = res.stripped_attributes;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkViewerMode {
    Card,
    ReaderSnapshot,
    Raw,
}

#[derive(Debug, Clone)]
pub struct LinkViewerModel {
    pub mode: LinkViewerMode,
    pub url: String,
    pub final_url: Option<String>,
    pub site_name: String,
    pub description: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub snapshot_html: Option<String>,
    pub snapshot_markdown: Option<String>,
    pub extracted_links: Vec<ExtractedLink>,
    extra_fields: Map<String, Value>,
}

impl Default for LinkViewerModel {
    fn default() -> Self {
        Self {
            mode: LinkViewerMode::Card,
            url: String::new(),
            final_url: None,
            site_name: String::new(),
            description: String::new(),
            notes: String::new(),
            tags: Vec::new(),
            snapshot_html: None,
            snapshot_markdown: None,
            extracted_links: Vec::new(),
            extra_fields: Map::new(),
        }
    }
}

impl LinkViewerModel {
    pub fn has_offline_snapshot(&self) -> bool {
        self.snapshot_markdown
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || self
                .snapshot_html
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn openable_url(&self) -> Option<String> {
        let candidate = self
            .final_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.url)
            .trim();
        let parsed = url::Url::parse(candidate).ok()?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        if scheme == "http" || scheme == "https" {
            Some(parsed.to_string())
        } else {
            None
        }
    }

    pub fn load(&mut self, content_inline: &str, tags: &[String]) {
        self.tags = tags.to_vec();
        self.extra_fields.clear();
        let trimmed = content_inline.trim();
        if trimmed.starts_with('{')
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        {
            self.url = map
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.final_url = map
                .get("final_url")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.site_name = map
                .get("site_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.description = map
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.notes = map
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.snapshot_html = map
                .get("snapshot_html")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.snapshot_markdown = map
                .get("snapshot_markdown")
                .and_then(Value::as_str)
                .map(str::to_string);

            const KNOWN: &[&str] = &[
                "url",
                "final_url",
                "site_name",
                "description",
                "notes",
                "snapshot_html",
                "snapshot_markdown",
            ];
            for (k, v) in map {
                if !KNOWN.contains(&k.as_str()) {
                    self.extra_fields.insert(k, v);
                }
            }
        } else {
            let mut lines = content_inline.lines();
            let first = lines.next().unwrap_or("").trim();
            if first.to_ascii_lowercase().starts_with("http://")
                || first.to_ascii_lowercase().starts_with("https://")
            {
                self.url = first.to_string();
                self.notes = lines.collect::<Vec<_>>().join("\n");
            } else {
                self.url.clear();
                self.notes = content_inline.to_string();
            }
            self.final_url = None;
            self.site_name.clear();
            self.description.clear();
            self.snapshot_html = None;
            self.snapshot_markdown = None;
        }
        self.refresh_extracted_links();
    }

    pub fn set_notes(&mut self, notes: String) {
        self.notes = notes;
        self.refresh_extracted_links();
    }

    pub fn refresh_extracted_links(&mut self) {
        self.extracted_links = extract_links_from_text(&self.notes);
    }

    pub fn snapshot_preview_text(&self) -> String {
        if let Some(md) = self
            .snapshot_markdown
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return md.to_string();
        }
        if let Some(html) = self
            .snapshot_html
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return HtmlSanitizer::sanitize(html).plain_preview;
        }
        String::new()
    }

    pub fn serialized_content_inline(&self) -> String {
        let mut payload = self.extra_fields.clone();
        payload.insert("url".to_string(), Value::String(self.url.clone()));
        if let Some(final_url) = self.final_url.as_deref().filter(|s| !s.is_empty()) {
            payload.insert(
                "final_url".to_string(),
                Value::String(final_url.to_string()),
            );
        }
        if !self.site_name.is_empty() {
            payload.insert(
                "site_name".to_string(),
                Value::String(self.site_name.clone()),
            );
        }
        if !self.description.is_empty() {
            payload.insert(
                "description".to_string(),
                Value::String(self.description.clone()),
            );
        }
        if !self.notes.is_empty() {
            payload.insert("notes".to_string(), Value::String(self.notes.clone()));
        }
        if let Some(html) = self.snapshot_html.as_deref().filter(|s| !s.is_empty()) {
            payload.insert("snapshot_html".to_string(), Value::String(html.to_string()));
        }
        if let Some(md) = self.snapshot_markdown.as_deref().filter(|s| !s.is_empty()) {
            payload.insert(
                "snapshot_markdown".to_string(),
                Value::String(md.to_string()),
            );
        }
        serde_json::to_string_pretty(&Value::Object(payload)).unwrap_or_else(|_| self.notes.clone())
    }
}

#[derive(Debug, Clone)]
pub struct ImageViewerModel {
    pub zoom_scale: f64,
    pub caption: String,
    pub alt_text: String,
    pub ocr_text: String,
    pub source_url: Option<String>,
    pub mime_type: String,
    pub blob_sha256: Option<String>,
    extra_fields: Map<String, Value>,
}

impl Default for ImageViewerModel {
    fn default() -> Self {
        Self {
            zoom_scale: 1.0,
            caption: String::new(),
            alt_text: String::new(),
            ocr_text: String::new(),
            source_url: None,
            mime_type: "image/png".to_string(),
            blob_sha256: None,
            extra_fields: Map::new(),
        }
    }
}

impl ImageViewerModel {
    pub fn load(&mut self, mime_type: &str, blob_sha256: Option<&str>, content_inline: &str) {
        self.mime_type = mime_type.to_string();
        self.blob_sha256 = blob_sha256.map(str::to_string);
        self.extra_fields.clear();
        let trimmed = content_inline.trim();
        if trimmed.starts_with('{')
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        {
            self.caption = map
                .get("caption")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.alt_text = map
                .get("alt")
                .or_else(|| map.get("alt_text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.ocr_text = map
                .get("ocr_text")
                .or_else(|| map.get("ocr"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.source_url = map
                .get("url")
                .or_else(|| map.get("blob_url"))
                .and_then(Value::as_str)
                .map(str::to_string);
            const KNOWN: &[&str] = &[
                "caption", "alt", "alt_text", "ocr_text", "ocr", "url", "blob_url",
            ];
            for (k, v) in map {
                if !KNOWN.contains(&k.as_str()) {
                    self.extra_fields.insert(k, v);
                }
            }
        } else if trimmed.to_ascii_lowercase().starts_with("http://")
            || trimmed.to_ascii_lowercase().starts_with("https://")
        {
            self.source_url = Some(trimmed.to_string());
            self.caption.clear();
            self.alt_text.clear();
            self.ocr_text.clear();
        } else {
            self.source_url = None;
            self.caption = content_inline.to_string();
            self.alt_text.clear();
            self.ocr_text.clear();
        }
    }

    pub fn zoom_in(&mut self) {
        self.zoom_scale = (self.zoom_scale * 1.25).min(8.0);
    }

    pub fn zoom_out(&mut self) {
        self.zoom_scale = (self.zoom_scale / 1.25).max(0.25);
    }

    pub fn reset_zoom(&mut self) {
        self.zoom_scale = 1.0;
    }

    pub fn serialized_content_inline(&self) -> String {
        let mut payload = self.extra_fields.clone();
        if !self.caption.is_empty() {
            payload.insert("caption".to_string(), Value::String(self.caption.clone()));
        }
        if !self.alt_text.is_empty() {
            payload.insert("alt".to_string(), Value::String(self.alt_text.clone()));
        }
        if !self.ocr_text.is_empty() {
            payload.insert("ocr_text".to_string(), Value::String(self.ocr_text.clone()));
        }
        if let Some(url) = self.source_url.as_deref().filter(|s| !s.is_empty()) {
            payload.insert("url".to_string(), Value::String(url.to_string()));
        }
        serde_json::to_string_pretty(&Value::Object(payload)).unwrap_or_else(|_| "{}".to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaTranscriptSegment {
    pub index: usize,
    pub timestamp_seconds: f64,
    pub formatted_timestamp: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct MediaViewerModel {
    pub source_url: Option<String>,
    pub current_time_seconds: f64,
    pub duration_seconds: f64,
    pub transcript_text: String,
    pub notes_text: String,
    pub segments: Vec<MediaTranscriptSegment>,
    extra_fields: Map<String, Value>,
    url_field_key: String,
}

impl Default for MediaViewerModel {
    fn default() -> Self {
        Self {
            source_url: None,
            current_time_seconds: 0.0,
            duration_seconds: 0.0,
            transcript_text: String::new(),
            notes_text: String::new(),
            segments: Vec::new(),
            extra_fields: Map::new(),
            url_field_key: "url".to_string(),
        }
    }
}

impl MediaViewerModel {
    pub fn load(&mut self, content_inline: &str) {
        self.extra_fields.clear();
        self.source_url = None;
        self.duration_seconds = 0.0;
        self.url_field_key = "url".to_string();

        let trimmed = content_inline.trim();
        if trimmed.starts_with('{')
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        {
            self.transcript_text = map
                .get("transcript")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.notes_text = map
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            self.duration_seconds = map.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(u) = map.get("url").and_then(Value::as_str) {
                self.source_url = Some(u.to_string());
                self.url_field_key = "url".to_string();
            } else if let Some(u) = map.get("stream_url").and_then(Value::as_str) {
                self.source_url = Some(u.to_string());
                self.url_field_key = "stream_url".to_string();
            }
            for (k, v) in map {
                if !matches!(k.as_str(), "transcript" | "notes" | "duration")
                    && k != self.url_field_key
                {
                    self.extra_fields.insert(k, v);
                }
            }
        } else if trimmed.to_ascii_lowercase().starts_with("http://")
            || trimmed.to_ascii_lowercase().starts_with("https://")
        {
            self.source_url = Some(trimmed.to_string());
            self.transcript_text.clear();
            self.notes_text.clear();
        } else {
            self.transcript_text = content_inline.to_string();
            self.notes_text.clear();
        }
        self.segments = Self::parse_transcript_segments(&self.transcript_text);
    }

    pub fn set_transcript(&mut self, text: String) {
        self.transcript_text = text;
        self.segments = Self::parse_transcript_segments(&self.transcript_text);
    }

    pub fn insert_timestamp_at_current_time(&mut self) {
        let stamp = Self::format_timestamp(self.current_time_seconds);
        if self.transcript_text.trim().is_empty() {
            self.transcript_text = format!("[{stamp}] ");
        } else {
            let suffix = if self.transcript_text.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            self.transcript_text
                .push_str(&format!("{suffix}[{stamp}] "));
        }
        self.segments = Self::parse_transcript_segments(&self.transcript_text);
    }

    pub fn serialized_content_inline(&self) -> String {
        let mut payload = self.extra_fields.clone();
        if let Some(url) = self.source_url.as_deref().filter(|s| !s.is_empty()) {
            payload.insert(self.url_field_key.clone(), Value::String(url.to_string()));
        }
        if !self.transcript_text.is_empty() {
            payload.insert(
                "transcript".to_string(),
                Value::String(self.transcript_text.clone()),
            );
        }
        if !self.notes_text.is_empty() {
            payload.insert("notes".to_string(), Value::String(self.notes_text.clone()));
        }
        if self.duration_seconds > 0.0 {
            payload.insert(
                "duration".to_string(),
                serde_json::json!(self.duration_seconds),
            );
        }
        serde_json::to_string_pretty(&Value::Object(payload)).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn format_timestamp(seconds: f64) -> String {
        let total = seconds.max(0.0).floor() as u64;
        let hrs = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hrs > 0 {
            format!("{hrs:02}:{mins:02}:{secs:02}")
        } else {
            format!("{mins:02}:{secs:02}")
        }
    }

    pub fn parse_transcript_segments(text: &str) -> Vec<MediaTranscriptSegment> {
        let mut segments = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            let Some(rest) = trimmed.strip_prefix('[') else {
                continue;
            };
            let Some(close_idx) = rest.find(']') else {
                continue;
            };
            let stamp = &rest[..close_idx];
            if let Some(seconds) = parse_timestamp_seconds(stamp) {
                let body = rest[close_idx + 1..].trim().to_string();
                segments.push(MediaTranscriptSegment {
                    index: idx,
                    timestamp_seconds: seconds,
                    formatted_timestamp: stamp.to_string(),
                    text: body,
                });
            }
        }
        segments
    }
}

fn parse_timestamp_seconds(raw: &str) -> Option<f64> {
    let parts: Vec<f64> = raw
        .split(':')
        .filter_map(|p| p.parse::<f64>().ok())
        .collect();
    match parts.len() {
        2 => Some(parts[0] * 60.0 + parts[1]),
        3 => Some(parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvTableData {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub fn parse_csv_table(text: &str, delimiter: char) -> CsvTableData {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut all_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = normalized.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current_field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                current_field.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == delimiter {
            current_row.push(std::mem::take(&mut current_field));
        } else if ch == '\n' {
            current_row.push(std::mem::take(&mut current_field));
            if !(current_row.len() == 1 && current_row[0].is_empty()) {
                all_rows.push(std::mem::take(&mut current_row));
            } else {
                current_row.clear();
            }
        } else {
            current_field.push(ch);
        }
        i += 1;
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field);
        all_rows.push(current_row);
    }

    let Some(headers) = all_rows.first().cloned() else {
        return CsvTableData {
            headers: Vec::new(),
            rows: Vec::new(),
        };
    };
    CsvTableData {
        headers,
        rows: all_rows.into_iter().skip(1).collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePreviewKind {
    Pdf,
    Csv,
    Text,
    Binary,
}

#[derive(Debug, Clone)]
pub struct FileViewerModel {
    pub preview_kind: FilePreviewKind,
    pub filename: String,
    pub mime_type: String,
    pub byte_size: u64,
    pub notes_text: String,
    pub csv_data: Option<CsvTableData>,
    pub text_preview: Option<String>,
    extra_fields: Map<String, Value>,
}

impl Default for FileViewerModel {
    fn default() -> Self {
        Self {
            preview_kind: FilePreviewKind::Binary,
            filename: String::new(),
            mime_type: "application/octet-stream".to_string(),
            byte_size: 0,
            notes_text: String::new(),
            csv_data: None,
            text_preview: None,
            extra_fields: Map::new(),
        }
    }
}

impl FileViewerModel {
    pub fn load(
        &mut self,
        title: &str,
        mime_type: &str,
        byte_size: u64,
        content_inline: &str,
        cached_blob: Option<&[u8]>,
    ) {
        let lower_mime = mime_type.to_ascii_lowercase();
        self.mime_type = lower_mime.clone();
        self.extra_fields.clear();
        self.csv_data = None;
        self.text_preview = None;

        let trimmed = content_inline.trim();
        let is_sidecar = if trimmed.starts_with('{')
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        {
            self.filename = map
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or(title)
                .to_string();
            self.notes_text = map
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            for (k, v) in map {
                if k != "filename" && k != "notes" {
                    self.extra_fields.insert(k, v);
                }
            }
            true
        } else {
            self.filename = title.to_string();
            self.notes_text = content_inline.to_string();
            false
        };

        let raw_bytes: Option<&[u8]> = if let Some(blob) = cached_blob {
            Some(blob)
        } else if !is_sidecar && !content_inline.is_empty() {
            Some(content_inline.as_bytes())
        } else {
            None
        };
        self.byte_size = raw_bytes.map_or(byte_size, |b| b.len() as u64);

        let lower_name = self.filename.to_ascii_lowercase();
        if lower_mime == "application/pdf" || lower_name.ends_with(".pdf") {
            self.preview_kind = FilePreviewKind::Pdf;
        } else if lower_mime.contains("csv")
            || lower_mime.contains("tab-separated")
            || lower_name.ends_with(".csv")
            || lower_name.ends_with(".tsv")
        {
            self.preview_kind = FilePreviewKind::Csv;
            if let Some(bytes) = raw_bytes
                && let Ok(text) = std::str::from_utf8(bytes)
            {
                let delim = if lower_mime.contains("tab-separated") || lower_name.ends_with(".tsv")
                {
                    '\t'
                } else {
                    ','
                };
                self.csv_data = Some(parse_csv_table(text, delim));
            }
        } else if let Some(bytes) = raw_bytes
            && let Ok(text) = std::str::from_utf8(bytes)
            && !text.contains('\0')
        {
            self.preview_kind = FilePreviewKind::Text;
            self.text_preview = Some(text.to_string());
        } else {
            self.preview_kind = FilePreviewKind::Binary;
        }
    }

    pub fn serialized_content_inline(&self) -> String {
        let mut payload = self.extra_fields.clone();
        if !self.filename.is_empty() {
            payload.insert("filename".to_string(), Value::String(self.filename.clone()));
        }
        if !self.notes_text.is_empty() {
            payload.insert("notes".to_string(), Value::String(self.notes_text.clone()));
        }
        serde_json::to_string_pretty(&Value::Object(payload)).unwrap_or_else(|_| "{}".to_string())
    }
}

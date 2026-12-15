use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use typica_formats::{
    JsonPatchOp, JsonlColumnType, JsonlFilter, JsonlFilterOp, JsonlQuery, MarkdownBlock,
    MarkdownBlockKind, MarkdownDocument, MarkdownSpan, MarkdownSpanKind, XmlQueryMatch,
    apply_json_patch, evaluate_jsonpath, extract_links_from_text, format_json as core_format_json,
    query_jsonl_stream, query_xml_nodes as core_query_xml_nodes, sniff_jsonl_schema,
    validate_json as core_validate_json,
};
use typica_model::LinkType;

use crate::error::FfiError;
use crate::types::FfiLinkType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiMarkdownBlockKind {
    Blank,
    Heading,
    FencedCode,
    BlockMath,
    Callout,
    Blockquote,
    Table,
    List,
    ThematicBreak,
    Paragraph,
}

impl From<MarkdownBlockKind> for FfiMarkdownBlockKind {
    fn from(kind: MarkdownBlockKind) -> Self {
        match kind {
            MarkdownBlockKind::Blank => Self::Blank,
            MarkdownBlockKind::Heading => Self::Heading,
            MarkdownBlockKind::FencedCode => Self::FencedCode,
            MarkdownBlockKind::BlockMath => Self::BlockMath,
            MarkdownBlockKind::Callout => Self::Callout,
            MarkdownBlockKind::Blockquote => Self::Blockquote,
            MarkdownBlockKind::Table => Self::Table,
            MarkdownBlockKind::List => Self::List,
            MarkdownBlockKind::ThematicBreak => Self::ThematicBreak,
            MarkdownBlockKind::Paragraph => Self::Paragraph,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiMarkdownSpan {
    pub kind_tag: String,
    pub utf8_start: u32,
    pub utf8_end: u32,
    pub utf16_start: u32,
    pub utf16_end: u32,
    pub heading_level: Option<u8>,
    pub link_url: Option<String>,
    pub code_language: Option<String>,
}

impl From<&MarkdownSpan> for FfiMarkdownSpan {
    fn from(span: &MarkdownSpan) -> Self {
        let mut heading_level = None;
        let mut link_url = None;
        let mut code_language = None;
        let kind_tag = match &span.kind {
            MarkdownSpanKind::Heading { level } => {
                heading_level = Some(*level);
                "heading".to_string()
            }
            MarkdownSpanKind::Strong => "strong".to_string(),
            MarkdownSpanKind::Emphasis => "emphasis".to_string(),
            MarkdownSpanKind::StrongEmphasis => "strong_emphasis".to_string(),
            MarkdownSpanKind::Strikethrough => "strikethrough".to_string(),
            MarkdownSpanKind::InlineCode => "inline_code".to_string(),
            MarkdownSpanKind::FencedCode { language, .. } => {
                code_language = language.clone();
                "fenced_code".to_string()
            }
            MarkdownSpanKind::CodeBody => "code_body".to_string(),
            MarkdownSpanKind::Link { url, .. } => {
                link_url = Some(url.clone());
                "link".to_string()
            }
            other => format!("{other:?}"),
        };
        Self {
            kind_tag,
            utf8_start: span.range.utf8.start as u32,
            utf8_end: span.range.utf8.end as u32,
            utf16_start: span.range.utf16.start as u32,
            utf16_end: span.range.utf16.end as u32,
            heading_level,
            link_url,
            code_language,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiMarkdownBlock {
    pub kind: FfiMarkdownBlockKind,
    pub line_start: u32,
    pub line_end: u32,
    pub utf8_start: u32,
    pub utf8_end: u32,
    pub utf16_start: u32,
    pub utf16_end: u32,
    pub spans: Vec<FfiMarkdownSpan>,
}

impl From<&MarkdownBlock> for FfiMarkdownBlock {
    fn from(block: &MarkdownBlock) -> Self {
        Self {
            kind: block.kind.into(),
            line_start: block.line_start as u32,
            line_end: block.line_end as u32,
            utf8_start: block.range.utf8.start as u32,
            utf8_end: block.range.utf8.end as u32,
            utf16_start: block.range.utf16.start as u32,
            utf16_end: block.range.utf16.end as u32,
            spans: block.spans.iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiMarkdownUpdate {
    pub source: String,
    pub reparsed_utf16_start: u32,
    pub reparsed_utf16_end: u32,
    pub delta_utf16: i64,
    pub blocks: Vec<FfiMarkdownBlock>,
}

#[derive(uniffi::Object)]
pub struct FfiMarkdownDocument {
    doc: Mutex<MarkdownDocument>,
}

#[uniffi::export]
impl FfiMarkdownDocument {
    #[uniffi::constructor]
    pub fn parse(source: String) -> Arc<Self> {
        Arc::new(Self {
            doc: Mutex::new(MarkdownDocument::parse(&source)),
        })
    }

    pub fn source(&self) -> String {
        self.doc.lock().expect("doc lock").text().to_string()
    }

    pub fn utf16_len(&self) -> u32 {
        self.doc
            .lock()
            .expect("doc lock")
            .text()
            .encode_utf16()
            .count() as u32
    }

    pub fn blocks(&self) -> Vec<FfiMarkdownBlock> {
        self.doc
            .lock()
            .expect("doc lock")
            .blocks()
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn spans(&self) -> Vec<FfiMarkdownSpan> {
        self.doc
            .lock()
            .expect("doc lock")
            .spans()
            .iter()
            .map(Into::into)
            .collect()
    }

    pub fn spans_in_utf16_range(&self, start: u32, end: u32) -> Vec<FfiMarkdownSpan> {
        self.doc
            .lock()
            .expect("doc lock")
            .spans_in_utf16_range(start as usize, end as usize)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn apply_utf16_edit(
        &self,
        utf16_start: u32,
        utf16_end: u32,
        replacement: String,
    ) -> Result<FfiMarkdownUpdate, FfiError> {
        let mut guard = self.doc.lock().expect("doc lock");
        let upd = guard.apply_utf16_edit(utf16_start as usize, utf16_end as usize, &replacement)?;
        Ok(FfiMarkdownUpdate {
            source: guard.text().to_string(),
            reparsed_utf16_start: upd.reparsed_utf16_range.start as u32,
            reparsed_utf16_end: upd.reparsed_utf16_range.end as u32,
            delta_utf16: upd.delta_utf16 as i64,
            blocks: guard.blocks().iter().map(Into::into).collect(),
        })
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiJsonlViewport {
    pub total_lines: u64,
    pub matched_rows: u64,
    pub offset: u64,
    pub limit: u64,
    pub rows: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiJsonlSchemaField {
    pub path: String,
    pub field_type: String,
    pub nullable: bool,
    pub present_count: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiXmlNode {
    pub tag: String,
    pub attributes: HashMap<String, String>,
    pub text: String,
    pub children_count: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiExtractedLink {
    pub target_id: String,
    pub link_type: FfiLinkType,
    pub context_snippet: String,
}

#[uniffi::export]
pub fn validate_json(input: String) -> Result<(), FfiError> {
    let _ = core_validate_json(&input)?;
    Ok(())
}

#[uniffi::export]
pub fn format_json(input: String, pretty: bool) -> Result<String, FfiError> {
    Ok(core_format_json(&input, pretty)?)
}

#[uniffi::export]
pub fn evaluate_jsonpath_json(input: String, path: String) -> Result<String, FfiError> {
    let doc = core_validate_json(&input)?;
    let matches = evaluate_jsonpath(&doc, &path)?;
    Ok(serde_json::to_string(&matches)?)
}

#[uniffi::export]
pub fn apply_json_patch_json(input: String, patch_json: String) -> Result<String, FfiError> {
    let doc = core_validate_json(&input)?;
    let ops: Vec<JsonPatchOp> = serde_json::from_str(&patch_json)?;
    let updated = apply_json_patch(&doc, &ops)?;
    Ok(serde_json::to_string_pretty(&updated)?)
}

#[uniffi::export]
pub fn query_jsonl_viewport_from_file(
    path: String,
    offset: u64,
    limit: u64,
    fields: Vec<String>,
) -> Result<FfiJsonlViewport, FfiError> {
    let file = File::open(&path)?;
    let reader = BufReader::new(file);
    let query = JsonlQuery {
        fields: if fields.is_empty() {
            None
        } else {
            Some(fields)
        },
        filters: Vec::new(),
        where_eq: BTreeMap::new(),
        offset: offset as usize,
        limit: limit as usize,
    };
    let page = query_jsonl_stream(reader, &query)?;
    let rows = page
        .rows
        .into_iter()
        .map(|r| serde_json::to_string(&r))
        .collect::<Result<Vec<String>, _>>()?;
    Ok(FfiJsonlViewport {
        total_lines: page.total_rows as u64,
        matched_rows: page.matched_rows as u64,
        offset: page.offset as u64,
        limit: page.limit as u64,
        rows,
    })
}

fn parse_jsonl_op(op: &str) -> Result<JsonlFilterOp, FfiError> {
    match op.trim().to_ascii_lowercase().as_str() {
        "eq" | "=" | "==" => Ok(JsonlFilterOp::Eq),
        "neq" | "ne" | "!=" => Ok(JsonlFilterOp::Neq),
        "contains" | "~=" => Ok(JsonlFilterOp::Contains),
        "gt" | ">" => Ok(JsonlFilterOp::Gt),
        "gte" | ">=" => Ok(JsonlFilterOp::Gte),
        "lt" | "<" => Ok(JsonlFilterOp::Lt),
        "lte" | "<=" => Ok(JsonlFilterOp::Lte),
        "exists" => Ok(JsonlFilterOp::Exists),
        other => Err(FfiError::InvalidInput {
            message: format!("unsupported filter op: {other}"),
        }),
    }
}

#[uniffi::export]
pub fn query_jsonl_text(
    input: String,
    filter_field: Option<String>,
    filter_op: Option<String>,
    filter_value: Option<String>,
    fields: Vec<String>,
    offset: u64,
    limit: u64,
) -> Result<FfiJsonlViewport, FfiError> {
    let mut filters = Vec::new();
    if let Some(field) = filter_field {
        let op = parse_jsonl_op(filter_op.as_deref().unwrap_or("eq"))?;
        let value = filter_value
            .map(|raw| serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw)));
        filters.push(JsonlFilter { field, op, value });
    }
    let query = JsonlQuery {
        fields: if fields.is_empty() {
            None
        } else {
            Some(fields)
        },
        filters,
        where_eq: BTreeMap::new(),
        offset: offset as usize,
        limit: limit as usize,
    };
    let page = query_jsonl_stream(Cursor::new(input.as_bytes()), &query)?;
    let rows = page
        .rows
        .into_iter()
        .map(|r| serde_json::to_string(&r))
        .collect::<Result<Vec<String>, _>>()?;
    Ok(FfiJsonlViewport {
        total_lines: page.total_rows as u64,
        matched_rows: page.matched_rows as u64,
        offset: page.offset as u64,
        limit: page.limit as u64,
        rows,
    })
}

fn jsonl_type_label(col_type: JsonlColumnType) -> String {
    match col_type {
        JsonlColumnType::Null => "null".to_string(),
        JsonlColumnType::Boolean => "boolean".to_string(),
        JsonlColumnType::Integer => "integer".to_string(),
        JsonlColumnType::Number => "number".to_string(),
        JsonlColumnType::String => "string".to_string(),
        JsonlColumnType::Array => "array".to_string(),
        JsonlColumnType::Object => "object".to_string(),
        JsonlColumnType::Mixed => "mixed".to_string(),
    }
}

#[uniffi::export]
pub fn sniff_jsonl_schema_from_file(
    path: String,
    sample_limit: u32,
) -> Result<Vec<FfiJsonlSchemaField>, FfiError> {
    let file = File::open(&path)?;
    let schema = sniff_jsonl_schema(BufReader::new(file), Some(sample_limit as usize))?;
    Ok(schema
        .columns
        .into_iter()
        .map(|c| FfiJsonlSchemaField {
            path: c.name,
            field_type: jsonl_type_label(c.inferred_type),
            nullable: c.nullable,
            present_count: c.non_null_count as u64,
        })
        .collect())
}

#[uniffi::export]
pub fn query_xml_nodes(input: String, xpath: String) -> Result<Vec<FfiXmlNode>, FfiError> {
    let matches = core_query_xml_nodes(&input, &xpath)?;
    Ok(matches
        .into_iter()
        .map(|m| match m {
            XmlQueryMatch::Text(t) => FfiXmlNode {
                tag: "#text".to_string(),
                attributes: HashMap::new(),
                text: t,
                children_count: 0,
            },
            XmlQueryMatch::Node(n) => FfiXmlNode {
                tag: n.tag,
                attributes: n.attributes.into_iter().collect(),
                text: n.text,
                children_count: n.children_count as u64,
            },
        })
        .collect())
}

#[uniffi::export]
pub fn extract_links(content: String) -> Vec<FfiExtractedLink> {
    extract_links_from_text(&content)
        .into_iter()
        .map(|l| FfiExtractedLink {
            target_id: l.target_id,
            link_type: match l.link_type {
                LinkType::Reference => FfiLinkType::Reference,
                LinkType::Embed => FfiLinkType::Embed,
            },
            context_snippet: l.context_snippet,
        })
        .collect()
}

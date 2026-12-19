pub mod cjk;
pub mod error;
pub mod export;
pub mod json;
pub mod jsonl;
pub mod links;
pub mod markdown;
pub mod text;
pub mod xml;

pub use cjk::{augment_text_with_cjk_bigrams, build_fts_match_query, extract_cjk_bigrams};
pub use error::FormatError;
pub use export::{
    build_export_json_value, extension_for_item, is_text_item_kind, is_text_preview_eligible,
    render_markdown_export, sanitize_export_filename, sanitize_filename_stem,
};
pub use json::{
    JsonPatchOp, JsonPatchOpKind, apply_json_patch, evaluate_jsonpath, format_json,
    json_values_equal, validate_json,
};
pub use jsonl::{
    JsonlColumnSchema, JsonlColumnType, JsonlFilter, JsonlFilterOp, JsonlIndex, JsonlPage,
    JsonlQuery, JsonlSchema, query_jsonl_stream, sniff_jsonl_schema,
};
pub use links::{ExtractedLink, extract_links_from_text};
pub use markdown::{
    MarkdownBlock, MarkdownBlockKind, MarkdownDocument, MarkdownSpan, MarkdownSpanKind,
    MarkdownUpdate, TableAlignment,
};
pub use text::{
    ByteRange, SpanRange, TextEdit, Utf16Range, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use typica_model::LinkType;
pub use xml::{
    XmlNode, XmlNodeSummary, XmlQueryMatch, XmlToken, parse_xml_document, query_xml_nodes,
    tokenize_xml,
};

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use typica_model::LinkType;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedLink {
    pub target_id: String,
    pub link_type: LinkType,
    pub context_snippet: String,
}

fn clean_link_target(raw_target: &str) -> &str {
    let without_alias = raw_target.split('|').next().unwrap_or("");
    let without_anchor = without_alias.split('#').next().unwrap_or("");
    without_anchor.trim()
}

fn extract_context_snippet(content: &str, match_index: usize, match_len: usize) -> String {
    let line_start = content[..match_index]
        .rfind('\n')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let after_match = (match_index + match_len).min(content.len());
    let line_end = content[after_match..]
        .find('\n')
        .map(|rel| after_match + rel)
        .unwrap_or(content.len());

    let line = content[line_start..line_end].trim();
    let total_chars = line.chars().count();
    if total_chars <= 160 {
        return line.to_owned();
    }

    let leading_trim = content[line_start..line_end]
        .len()
        .saturating_sub(content[line_start..line_end].trim_start().len());
    let rel_bytes = match_index.saturating_sub(line_start + leading_trim);
    let rel_chars = line[..rel_bytes.min(line.len())].chars().count();
    let slice_start = rel_chars.saturating_sub(60);
    line.chars().skip(slice_start).take(160).collect()
}

fn is_valid_target_id(target_id: &str) -> bool {
    !target_id.is_empty()
        && target_id.encode_utf16().count() <= 128
        && !target_id
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c == '\\')
}

fn is_typica_uri_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

pub fn extract_links_from_text(content: &str) -> Vec<ExtractedLink> {
    let mut results = Vec::new();
    let mut seen: HashSet<(LinkType, String)> = HashSet::new();

    let mut push_link = |target_id: &str, link_type: LinkType, index: usize, len: usize| {
        if !is_valid_target_id(target_id) {
            return;
        }
        let key = (link_type, target_id.to_owned());
        if seen.insert(key) {
            results.push(ExtractedLink {
                target_id: target_id.to_owned(),
                link_type,
                context_snippet: extract_context_snippet(content, index, len),
            });
        }
    };

    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let is_embed = bytes[i] == b'!' && bytes.get(i + 1..i + 3) == Some(b"[[");
        let open_pos = if is_embed {
            Some(i + 1)
        } else if bytes.get(i..i + 2) == Some(b"[[") {
            Some(i)
        } else {
            None
        };
        if let Some(bracket_start) = open_pos {
            let inner_start = bracket_start + 2;
            if let Some(close_rel) = content[inner_start..].find("]]")
                && close_rel > 0
                && !content[inner_start..inner_start + close_rel].contains(']')
            {
                let raw_inner = &content[inner_start..inner_start + close_rel];
                let target_id = clean_link_target(raw_inner);
                let match_len = (inner_start + close_rel + 2) - i;
                let link_type = if is_embed {
                    LinkType::Embed
                } else {
                    LinkType::Reference
                };
                push_link(target_id, link_type, i, match_len);
                i = inner_start + close_rel + 2;
                continue;
            }
        }
        i += 1;
    }

    let prefix = "typica://item/";
    let mut search_pos = 0usize;
    while let Some(rel) = content[search_pos..].find(prefix) {
        let match_start = search_pos + rel;
        let id_start = match_start + prefix.len();
        let mut id_end = id_start;
        while id_end < bytes.len() && is_typica_uri_char(bytes[id_end]) {
            id_end += 1;
        }
        if id_end > id_start {
            let target_id = &content[id_start..id_end];
            push_link(
                target_id,
                LinkType::Reference,
                match_start,
                id_end - match_start,
            );
            search_pos = id_end;
        } else {
            search_pos = id_start;
        }
    }

    results
}

use crate::error::FormatError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum XmlToken {
    ProcessingInstruction(String),
    Comment(String),
    Doctype(String),
    CData(String),
    StartTag {
        name: String,
        attributes: BTreeMap<String, String>,
    },
    SelfClosingTag {
        name: String,
        attributes: BTreeMap<String, String>,
    },
    EndTag {
        name: String,
    },
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XmlNode {
    pub tag: String,
    pub attributes: BTreeMap<String, String>,
    pub text: String,
    pub children: Vec<XmlNode>,
}

impl XmlNode {
    pub fn collect_text(&self) -> String {
        if self.children.is_empty() {
            return self.text.clone();
        }
        let mut parts = Vec::new();
        if !self.text.is_empty() {
            parts.push(self.text.clone());
        }
        for child in &self.children {
            let child_text = child.collect_text();
            if !child_text.is_empty() {
                parts.push(child_text);
            }
        }
        parts.join(" ").trim().to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XmlNodeSummary {
    pub tag: String,
    pub attributes: BTreeMap<String, String>,
    pub text: String,
    pub children_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum XmlQueryMatch {
    Text(String),
    Node(XmlNodeSummary),
}

fn decode_xml_entities(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn is_xml_name_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_xml_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '.' | '-')
}

fn forbidden_attr_keys() -> HashSet<&'static str> {
    HashSet::from(["__proto__", "constructor", "prototype"])
}

fn parse_attributes(raw: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let forbidden = forbidden_attr_keys();
    let mut pos = 0usize;
    let bytes = raw.as_bytes();

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let name_start = pos;
        let first_ch = raw[pos..].chars().next().unwrap_or(' ');
        if !is_xml_name_start(first_ch) {
            pos += first_ch.len_utf8();
            continue;
        }
        pos += first_ch.len_utf8();
        while pos < bytes.len() {
            let ch = raw[pos..].chars().next().unwrap_or(' ');
            if is_xml_name_char(ch) {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let key = &raw[name_start..pos];
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] != b'=' {
            continue;
        }
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let quote = bytes[pos];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        pos += 1;
        let val_start = pos;
        while pos < bytes.len() && bytes[pos] != quote {
            pos += 1;
        }
        let raw_val = &raw[val_start..pos];
        if pos < bytes.len() {
            pos += 1;
        }
        if !forbidden.contains(key) {
            attrs.insert(key.to_owned(), decode_xml_entities(raw_val));
        }
    }

    attrs
}

fn find_tag_end(xml: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let bytes = xml.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

pub fn tokenize_xml(xml: &str) -> Result<Vec<XmlToken>, FormatError> {
    let trimmed = xml.trim();
    if trimmed.is_empty() {
        return Err(FormatError::InvalidXml("Empty XML document".to_owned()));
    }
    let mut tokens = Vec::new();
    let mut cursor = 0usize;
    let len = trimmed.len();

    while cursor < len {
        let Some(lt_rel) = trimmed[cursor..].find('<') else {
            let tail = decode_xml_entities(&trimmed[cursor..]).trim().to_owned();
            if !tail.is_empty() {
                tokens.push(XmlToken::Text(tail));
            }
            break;
        };
        let lt_pos = cursor + lt_rel;
        if lt_pos > cursor {
            let text = decode_xml_entities(&trimmed[cursor..lt_pos])
                .trim()
                .to_owned();
            if !text.is_empty() {
                tokens.push(XmlToken::Text(text));
            }
        }

        let rest = &trimmed[lt_pos..];
        if rest.starts_with("<?") {
            let end_rel = rest.find("?>").ok_or_else(|| {
                FormatError::InvalidXml("Unclosed processing instruction".to_owned())
            })?;
            tokens.push(XmlToken::ProcessingInstruction(
                rest[2..end_rel].trim().to_owned(),
            ));
            cursor = lt_pos + end_rel + 2;
            continue;
        }
        if rest.starts_with("<!--") {
            let end_rel = rest
                .find("-->")
                .ok_or_else(|| FormatError::InvalidXml("Unclosed XML comment".to_owned()))?;
            tokens.push(XmlToken::Comment(rest[4..end_rel].trim().to_owned()));
            cursor = lt_pos + end_rel + 3;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end_rel = rest
                .find("]]>")
                .ok_or_else(|| FormatError::InvalidXml("Unclosed CDATA section".to_owned()))?;
            tokens.push(XmlToken::CData(rest[9..end_rel].to_owned()));
            cursor = lt_pos + end_rel + 3;
            continue;
        }
        if rest
            .as_bytes()
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<!DOCTYPE"))
        {
            let end_pos = find_tag_end(trimmed, lt_pos + 9)
                .ok_or_else(|| FormatError::InvalidXml("Unclosed DOCTYPE".to_owned()))?;
            tokens.push(XmlToken::Doctype(
                trimmed[lt_pos + 9..end_pos].trim().to_owned(),
            ));
            cursor = end_pos + 1;
            continue;
        }

        let gt_pos = find_tag_end(trimmed, lt_pos + 1)
            .ok_or_else(|| FormatError::InvalidXml("Unclosed XML tag".to_owned()))?;
        let inside = trimmed[lt_pos + 1..gt_pos].trim();
        if inside.is_empty() {
            return Err(FormatError::InvalidXml("Empty XML tag".to_owned()));
        }

        if let Some(closing_raw) = inside.strip_prefix('/') {
            let tag_name = closing_raw.trim();
            if tag_name.is_empty()
                || !tag_name.chars().next().is_some_and(is_xml_name_start)
                || !tag_name.chars().all(is_xml_name_char)
            {
                return Err(FormatError::InvalidXml(format!(
                    "Invalid closing XML tag: </{tag_name}>"
                )));
            }
            tokens.push(XmlToken::EndTag {
                name: tag_name.to_owned(),
            });
            cursor = gt_pos + 1;
            continue;
        }

        let (body, self_closing) = if let Some(stripped) = inside.strip_suffix('/') {
            (stripped.trim_end(), true)
        } else {
            (inside, false)
        };

        let mut name_end = 0usize;
        for (idx, ch) in body.char_indices() {
            if idx == 0 {
                if !is_xml_name_start(ch) {
                    return Err(FormatError::InvalidXml(format!(
                        "Invalid XML tag name in <{body}>"
                    )));
                }
                name_end = ch.len_utf8();
            } else if is_xml_name_char(ch) {
                name_end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let tag_name = &body[..name_end];
        let attr_part = &body[name_end..];
        let attributes = parse_attributes(attr_part);
        if self_closing {
            tokens.push(XmlToken::SelfClosingTag {
                name: tag_name.to_owned(),
                attributes,
            });
        } else {
            tokens.push(XmlToken::StartTag {
                name: tag_name.to_owned(),
                attributes,
            });
        }
        cursor = gt_pos + 1;
    }

    Ok(tokens)
}

pub fn parse_xml_document(xml: &str) -> Result<XmlNode, FormatError> {
    let tokens = tokenize_xml(xml)?;
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    for token in tokens {
        match token {
            XmlToken::ProcessingInstruction(_) | XmlToken::Comment(_) | XmlToken::Doctype(_) => {}
            XmlToken::Text(text) | XmlToken::CData(text) => {
                if let Some(top) = stack.last_mut() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if !top.text.is_empty() {
                            top.text.push(' ');
                        }
                        top.text.push_str(trimmed);
                    }
                }
            }
            XmlToken::StartTag { name, attributes } => {
                stack.push(XmlNode {
                    tag: name,
                    attributes,
                    text: String::new(),
                    children: Vec::new(),
                });
            }
            XmlToken::SelfClosingTag { name, attributes } => {
                let node = XmlNode {
                    tag: name,
                    attributes,
                    text: String::new(),
                    children: Vec::new(),
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else if root.is_none() {
                    root = Some(node);
                } else {
                    return Err(FormatError::InvalidXml(
                        "Multiple root XML elements are not allowed".to_owned(),
                    ));
                }
            }
            XmlToken::EndTag { name } => {
                let Some(top) = stack.pop() else {
                    return Err(FormatError::InvalidXml(format!(
                        "Mismatched XML closing tag: </{name}>"
                    )));
                };
                if top.tag != name {
                    return Err(FormatError::InvalidXml(format!(
                        "Mismatched XML closing tag: </{name}>"
                    )));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(top);
                } else if root.is_none() {
                    root = Some(top);
                } else {
                    return Err(FormatError::InvalidXml(
                        "Multiple root XML elements are not allowed".to_owned(),
                    ));
                }
            }
        }
    }

    if !stack.is_empty() {
        return Err(FormatError::InvalidXml("Malformed XML document".to_owned()));
    }

    root.ok_or_else(|| FormatError::InvalidXml("Empty XML document".to_owned()))
}

#[derive(Debug, Clone)]
struct AttrFilter {
    name: String,
    value: Option<String>,
}

#[derive(Debug, Clone)]
struct XPathStep {
    descendant: bool,
    tag: String,
    attr_extract: Option<String>,
    text_extract: bool,
    index_filter: Option<usize>,
    attr_filter: Option<AttrFilter>,
}

fn parse_attr_predicate(pred: &str) -> Result<AttrFilter, FormatError> {
    let Some(rest) = pred.strip_prefix('@') else {
        return Err(FormatError::InvalidXPath(format!(
            "Unsupported XPath predicate: [{pred}]"
        )));
    };
    if let Some((raw_name, raw_rhs)) = rest.split_once('=') {
        let name = raw_name.trim();
        let rhs = raw_rhs.trim();
        if name.is_empty()
            || !name.chars().next().is_some_and(is_xml_name_start)
            || !name.chars().all(is_xml_name_char)
        {
            return Err(FormatError::InvalidXPath(format!(
                "Unsupported XPath predicate: [{pred}]"
            )));
        }
        if ((rhs.starts_with('"') && rhs.ends_with('"'))
            || (rhs.starts_with('\'') && rhs.ends_with('\'')))
            && rhs.len() >= 2
        {
            return Ok(AttrFilter {
                name: name.to_owned(),
                value: Some(rhs[1..rhs.len() - 1].to_owned()),
            });
        }
        return Err(FormatError::InvalidXPath(format!(
            "Unsupported XPath predicate: [{pred}]"
        )));
    }
    if rest.is_empty()
        || !rest.chars().next().is_some_and(is_xml_name_start)
        || !rest.chars().all(is_xml_name_char)
    {
        return Err(FormatError::InvalidXPath(format!(
            "Unsupported XPath predicate: [{pred}]"
        )));
    }
    Ok(AttrFilter {
        name: rest.to_owned(),
        value: None,
    })
}

fn parse_xpath(xpath: &str) -> Result<Vec<XPathStep>, FormatError> {
    let trimmed = xpath.trim();
    if trimmed.is_empty() {
        return Err(FormatError::InvalidXPath(
            "XPath cannot be empty".to_owned(),
        ));
    }

    let mut steps = Vec::new();
    let mut pos = 0usize;
    let len = trimmed.len();

    while pos < len {
        let mut descendant = false;
        if trimmed[pos..].starts_with("//") {
            descendant = true;
            pos += 2;
        } else if trimmed[pos..].starts_with('/') {
            pos += 1;
            if pos >= len {
                break;
            }
        }

        let mut next_slash = len;
        let mut in_quote: Option<char> = None;
        for (rel_idx, ch) in trimmed[pos..].char_indices() {
            if let Some(q) = in_quote {
                if ch == q {
                    in_quote = None;
                }
                continue;
            }
            if ch == '\'' || ch == '"' {
                in_quote = Some(ch);
                continue;
            }
            if ch == '/' {
                next_slash = pos + rel_idx;
                break;
            }
        }

        let segment = trimmed[pos..next_slash].trim();
        pos = next_slash;
        if segment.is_empty() {
            continue;
        }

        if let Some(attr) = segment.strip_prefix('@') {
            steps.push(XPathStep {
                descendant: false,
                tag: String::new(),
                attr_extract: Some(attr.to_owned()),
                text_extract: false,
                index_filter: None,
                attr_filter: None,
            });
            continue;
        }

        if segment == "text()" {
            steps.push(XPathStep {
                descendant: false,
                tag: String::new(),
                attr_extract: None,
                text_extract: true,
                index_filter: None,
                attr_filter: None,
            });
            continue;
        }

        let (tag, index_filter, attr_filter) = if let Some(bracket_idx) = segment.find('[') {
            let tag = segment[..bracket_idx].trim();
            if tag.is_empty() {
                return Err(FormatError::InvalidXPath(format!(
                    "Invalid XPath segment: {segment}"
                )));
            }
            if !segment.ends_with(']') {
                return Err(FormatError::InvalidXPath(format!(
                    "Unclosed predicate in XPath: {segment}"
                )));
            }
            let pred = segment[bracket_idx + 1..segment.len() - 1].trim();
            if !pred.is_empty() && pred.bytes().all(|b| b.is_ascii_digit()) {
                let idx = pred.parse::<usize>().map_err(|_| {
                    FormatError::InvalidXPath(format!("Invalid XPath index: {pred}"))
                })?;
                if idx < 1 {
                    return Err(FormatError::InvalidXPath(
                        "XPath indices are 1-based".to_owned(),
                    ));
                }
                (tag, Some(idx), None)
            } else {
                (tag, None, Some(parse_attr_predicate(pred)?))
            }
        } else {
            (segment, None, None)
        };

        if tag.is_empty() {
            return Err(FormatError::InvalidXPath(format!(
                "Invalid XPath segment: {segment}"
            )));
        }

        steps.push(XPathStep {
            descendant,
            tag: tag.to_owned(),
            attr_extract: None,
            text_extract: false,
            index_filter,
            attr_filter,
        });
    }

    if steps.is_empty() {
        return Err(FormatError::InvalidXPath(
            "Invalid XPath expression".to_owned(),
        ));
    }
    Ok(steps)
}

fn collect_descendants<'a>(node: &'a XmlNode, include_self: bool, out: &mut Vec<&'a XmlNode>) {
    if include_self {
        out.push(node);
    }
    for child in &node.children {
        collect_descendants(child, true, out);
    }
}

fn matches_step(node: &XmlNode, step: &XPathStep) -> bool {
    if step.tag != "*" && node.tag != step.tag {
        return false;
    }
    if let Some(filter) = &step.attr_filter {
        let Some(actual) = node.attributes.get(&filter.name) else {
            return false;
        };
        if let Some(expected) = &filter.value
            && actual != expected
        {
            return false;
        }
    }
    true
}

pub fn query_xml_nodes(xml: &str, xpath: &str) -> Result<Vec<XmlQueryMatch>, FormatError> {
    let root = parse_xml_document(xml)?;
    let steps = parse_xpath(xpath)?;
    let mut current_nodes: Vec<&XmlNode> = Vec::new();

    for (idx, step) in steps.iter().enumerate() {
        if let Some(attr) = &step.attr_extract {
            return Ok(current_nodes
                .into_iter()
                .filter_map(|node| node.attributes.get(attr).cloned())
                .map(XmlQueryMatch::Text)
                .collect());
        }
        if step.text_extract {
            return Ok(current_nodes
                .into_iter()
                .map(|node| XmlQueryMatch::Text(node.collect_text()))
                .collect());
        }

        let mut candidates = Vec::new();
        if idx == 0 {
            let mut pool = Vec::new();
            if step.descendant {
                collect_descendants(&root, true, &mut pool);
            } else {
                pool.push(&root);
            }
            for node in pool {
                if matches_step(node, step) {
                    candidates.push(node);
                }
            }
        } else {
            for parent in current_nodes {
                let mut pool = Vec::new();
                if step.descendant {
                    collect_descendants(parent, false, &mut pool);
                } else {
                    pool.extend(parent.children.iter());
                }
                for node in pool {
                    if matches_step(node, step) {
                        candidates.push(node);
                    }
                }
            }
        }

        if let Some(target_idx) = step.index_filter {
            current_nodes = candidates
                .get(target_idx - 1)
                .copied()
                .into_iter()
                .collect();
        } else {
            current_nodes = candidates;
        }
    }

    Ok(current_nodes
        .into_iter()
        .map(|node| {
            XmlQueryMatch::Node(XmlNodeSummary {
                tag: node.tag.clone(),
                attributes: node.attributes.clone(),
                text: node.collect_text(),
                children_count: node.children.len(),
            })
        })
        .collect())
}

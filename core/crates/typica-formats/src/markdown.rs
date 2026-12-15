use crate::error::FormatError;
use crate::text::{ByteRange, SpanRange, TextEdit, Utf16Range, shift_offset, utf8_to_utf16_offset};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MarkdownSpanKind {
    Heading {
        level: u8,
    },
    Strong,
    Emphasis,
    StrongEmphasis,
    Strikethrough,
    InlineCode,
    FencedCode {
        language: Option<String>,
        fence_char: char,
        fence_len: usize,
    },
    CodeBody,
    Link {
        url: String,
        title: Option<String>,
    },
    Image {
        url: String,
        alt: String,
        title: Option<String>,
    },
    WikiLink {
        target_id: String,
        anchor: Option<String>,
        alias: Option<String>,
    },
    Embed {
        target_id: String,
        anchor: Option<String>,
        alias: Option<String>,
    },
    TypicaUri {
        target_id: String,
    },
    Autolink {
        url: String,
    },
    Blockquote,
    Callout {
        kind: String,
        title: Option<String>,
    },
    Table {
        alignments: Vec<TableAlignment>,
    },
    TableRow {
        is_header: bool,
        is_delimiter: bool,
    },
    TableCell {
        column: usize,
        alignment: TableAlignment,
        is_header: bool,
    },
    InlineMath,
    BlockMath,
    ThematicBreak,
    ListItem {
        ordered: bool,
        checked: Option<bool>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownSpan {
    pub kind: MarkdownSpanKind,
    pub range: SpanRange,
    pub content_range: Option<SpanRange>,
    pub syntax_ranges: Vec<SpanRange>,
}

impl MarkdownSpan {
    fn shifted(&self, delta_utf8: isize, delta_utf16: isize) -> Self {
        Self {
            kind: self.kind.clone(),
            range: self.range.shifted(delta_utf8, delta_utf16),
            content_range: self
                .content_range
                .map(|r| r.shifted(delta_utf8, delta_utf16)),
            syntax_ranges: self
                .syntax_ranges
                .iter()
                .map(|r| r.shifted(delta_utf8, delta_utf16))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkdownBlockKind {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownBlock {
    pub kind: MarkdownBlockKind,
    pub line_start: usize,
    pub line_end: usize,
    pub range: SpanRange,
    pub spans: Vec<MarkdownSpan>,
}

impl MarkdownBlock {
    fn shifted(&self, delta_lines: isize, delta_utf8: isize, delta_utf16: isize) -> Self {
        Self {
            kind: self.kind,
            line_start: shift_offset(self.line_start, delta_lines),
            line_end: shift_offset(self.line_end, delta_lines),
            range: self.range.shifted(delta_utf8, delta_utf16),
            spans: self
                .spans
                .iter()
                .map(|s| s.shifted(delta_utf8, delta_utf16))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownUpdate {
    pub reparsed_block_range: Range<usize>,
    pub reparsed_utf8_range: ByteRange,
    pub reparsed_utf16_range: Utf16Range,
    pub shifted_blocks: usize,
    pub delta_utf8: isize,
    pub delta_utf16: isize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownDocument {
    text: String,
    blocks: Vec<MarkdownBlock>,
}

impl MarkdownDocument {
    pub fn parse(source: &str) -> Self {
        let lines = split_lines(source, 0, 0);
        let mut blocks = Vec::new();
        let mut idx = 0usize;
        while idx < lines.len() {
            let (block, next_idx) = parse_block(source, &lines, idx, 0);
            blocks.push(block);
            idx = next_idx;
        }
        Self {
            text: source.to_owned(),
            blocks,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn blocks(&self) -> &[MarkdownBlock] {
        &self.blocks
    }

    pub fn spans(&self) -> Vec<MarkdownSpan> {
        let mut out = Vec::new();
        for block in &self.blocks {
            out.extend(block.spans.iter().cloned());
        }
        out
    }

    pub fn spans_in_utf8_range(&self, start: usize, end: usize) -> Vec<&MarkdownSpan> {
        let mut out = Vec::new();
        for block in &self.blocks {
            if block.range.utf8.end < start {
                continue;
            }
            if block.range.utf8.start > end {
                break;
            }
            for span in &block.spans {
                if span.range.utf8.end >= start && span.range.utf8.start <= end {
                    out.push(span);
                }
            }
        }
        out
    }

    pub fn spans_in_utf16_range(&self, start: usize, end: usize) -> Vec<&MarkdownSpan> {
        let mut out = Vec::new();
        for block in &self.blocks {
            if block.range.utf16.end < start {
                continue;
            }
            if block.range.utf16.start > end {
                break;
            }
            for span in &block.spans {
                if span.range.utf16.end >= start && span.range.utf16.start <= end {
                    out.push(span);
                }
            }
        }
        out
    }

    pub fn apply_utf16_edit(
        &mut self,
        utf16_start: usize,
        utf16_end: usize,
        replacement: &str,
    ) -> Result<MarkdownUpdate, FormatError> {
        let edit = TextEdit::from_utf16(&self.text, utf16_start, utf16_end, replacement)?;
        self.apply_edit(edit)
    }

    pub fn apply_edit(&mut self, edit: TextEdit) -> Result<MarkdownUpdate, FormatError> {
        let start = edit.utf8_range.start;
        let end = edit.utf8_range.end;
        if start > end || end > self.text.len() {
            return Err(FormatError::InvalidMarkdownEdit(
                "edit byte range out of bounds".to_owned(),
            ));
        }
        if !self.text.is_char_boundary(start) || !self.text.is_char_boundary(end) {
            return Err(FormatError::InvalidMarkdownEdit(
                "edit byte range does not align with UTF-8 char boundaries".to_owned(),
            ));
        }

        let old_utf16_start = utf8_to_utf16_offset(&self.text, start)?;
        let old_utf16_end = utf8_to_utf16_offset(&self.text, end)?;
        let repl_utf16_len: usize = edit.replacement.chars().map(char::len_utf16).sum();
        let delta_utf8 = edit.replacement.len() as isize - (end - start) as isize;
        let delta_utf16 = repl_utf16_len as isize - (old_utf16_end - old_utf16_start) as isize;

        if self.blocks.is_empty() {
            self.text.replace_range(start..end, &edit.replacement);
            let full = Self::parse(&self.text);
            let reparsed_end_utf8 = self.text.len();
            let reparsed_end_utf16: usize = self.text.chars().map(char::len_utf16).sum();
            self.blocks = full.blocks;
            return Ok(MarkdownUpdate {
                reparsed_block_range: 0..self.blocks.len(),
                reparsed_utf8_range: ByteRange::new(0, reparsed_end_utf8),
                reparsed_utf16_range: Utf16Range::new(0, reparsed_end_utf16),
                shifted_blocks: 0,
                delta_utf8,
                delta_utf16,
            });
        }

        let first_overlapping = self
            .blocks
            .iter()
            .position(|b| b.range.utf8.end >= start)
            .unwrap_or(self.blocks.len().saturating_sub(1));
        let dirty_start_idx = first_overlapping.saturating_sub(1);

        let dirty_end_idx = self
            .blocks
            .iter()
            .position(|b| b.range.utf8.start > end)
            .map(|i| (i + 1).min(self.blocks.len()))
            .unwrap_or(self.blocks.len());

        let start_byte = self.blocks[dirty_start_idx].range.utf8.start;
        let start_utf16 = self.blocks[dirty_start_idx].range.utf16.start;
        let start_line = self.blocks[dirty_start_idx].line_start;

        self.text.replace_range(start..end, &edit.replacement);
        let edit_new_end_utf8 = start + edit.replacement.len();

        let tail_lines = split_lines(&self.text[start_byte..], start_byte, start_utf16);
        let mut new_blocks = Vec::new();
        let mut line_idx = 0usize;
        let mut resume_old_idx: Option<usize> = None;

        while line_idx < tail_lines.len() {
            let (block, next_line_idx) = parse_block(&self.text, &tail_lines, line_idx, start_line);
            let cur_utf8_end = block.range.utf8.end;
            let last_kind = block.kind;
            new_blocks.push(block);
            line_idx = next_line_idx;

            if cur_utf8_end >= edit_new_end_utf8
                && let Some(next_line) = tail_lines.get(next_line_idx)
                && let Some(matched_idx) = find_realignment_block(
                    &self.blocks,
                    dirty_end_idx,
                    next_line.content_start,
                    delta_utf8,
                    last_kind,
                )
            {
                resume_old_idx = Some(matched_idx);
                break;
            }
        }

        let new_count = new_blocks.len();
        let reparsed_utf8_end = new_blocks
            .last()
            .map(|b| b.range.utf8.end)
            .unwrap_or(start_byte);
        let reparsed_utf16_end = new_blocks
            .last()
            .map(|b| b.range.utf16.end)
            .unwrap_or(start_utf16);

        let mut updated_blocks = Vec::with_capacity(
            dirty_start_idx + new_count + self.blocks.len().saturating_sub(dirty_end_idx),
        );
        updated_blocks.extend(self.blocks[..dirty_start_idx].iter().cloned());
        updated_blocks.extend(new_blocks);

        let shifted_blocks = if let Some(old_idx) = resume_old_idx {
            let resumed_line = updated_blocks
                .last()
                .map(|b| b.line_end)
                .unwrap_or(start_line);
            let delta_lines = resumed_line as isize - self.blocks[old_idx].line_start as isize;
            let count = self.blocks.len() - old_idx;
            for old_blk in &self.blocks[old_idx..] {
                updated_blocks.push(old_blk.shifted(delta_lines, delta_utf8, delta_utf16));
            }
            count
        } else {
            0
        };

        self.blocks = updated_blocks;

        Ok(MarkdownUpdate {
            reparsed_block_range: dirty_start_idx..(dirty_start_idx + new_count),
            reparsed_utf8_range: ByteRange::new(start_byte, reparsed_utf8_end),
            reparsed_utf16_range: Utf16Range::new(start_utf16, reparsed_utf16_end),
            shifted_blocks,
            delta_utf8,
            delta_utf16,
        })
    }
}

fn find_realignment_block(
    old_blocks: &[MarkdownBlock],
    min_idx: usize,
    next_utf8_start: usize,
    delta_utf8: isize,
    last_parsed_kind: MarkdownBlockKind,
) -> Option<usize> {
    for (idx, blk) in old_blocks.iter().enumerate().skip(min_idx) {
        let shifted_start = shift_offset(blk.range.utf8.start, delta_utf8);
        if shifted_start == next_utf8_start {
            let safe_boundary = blk.kind != MarkdownBlockKind::Paragraph
                || matches!(
                    last_parsed_kind,
                    MarkdownBlockKind::Blank
                        | MarkdownBlockKind::Heading
                        | MarkdownBlockKind::FencedCode
                        | MarkdownBlockKind::BlockMath
                        | MarkdownBlockKind::ThematicBreak
                );
            if safe_boundary {
                return Some(idx);
            }
        }
        if shifted_start > next_utf8_start {
            break;
        }
    }
    None
}

#[derive(Clone, Copy)]
struct LineSlice {
    content_start: usize,
    content_end: usize,
    utf16_start: usize,
    utf16_content_end: usize,
}

fn split_lines(slice: &str, base_utf8: usize, base_utf16: usize) -> Vec<LineSlice> {
    let mut lines = Vec::new();
    let bytes = slice.as_bytes();
    let mut pos = 0usize;
    let mut utf16_pos = base_utf16;

    while pos < bytes.len() {
        let line_start = pos;
        let line_utf16_start = utf16_pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let mut content_end = pos;
        if content_end > line_start && bytes[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        let content_utf16_len: usize = slice[line_start..content_end]
            .chars()
            .map(char::len_utf16)
            .sum();
        let utf16_content_end = line_utf16_start + content_utf16_len;

        let eol_len = if pos < bytes.len() && bytes[pos] == b'\n' {
            pos += 1;
            1usize
        } else {
            0usize
        };
        let cr_len = usize::from(content_end < pos - eol_len);
        utf16_pos = utf16_content_end + cr_len + eol_len;

        lines.push(LineSlice {
            content_start: base_utf8 + line_start,
            content_end: base_utf8 + content_end,
            utf16_start: line_utf16_start,
            utf16_content_end,
        });
    }

    lines
}

struct LineMapper {
    base_utf8: usize,
    base_utf16: usize,
    utf16_offsets: Option<Vec<usize>>,
}

impl LineMapper {
    fn new(line: &str, base_utf8: usize, base_utf16: usize) -> Self {
        if line.is_ascii() {
            return Self {
                base_utf8,
                base_utf16,
                utf16_offsets: None,
            };
        }
        let mut map = vec![0usize; line.len() + 1];
        let mut acc = 0usize;
        for (idx, ch) in line.char_indices() {
            map[idx] = acc;
            acc += ch.len_utf16();
        }
        map[line.len()] = acc;
        Self {
            base_utf8,
            base_utf16,
            utf16_offsets: Some(map),
        }
    }

    fn span_range(&self, rel_start: usize, rel_end: usize) -> SpanRange {
        let utf8 = ByteRange::new(self.base_utf8 + rel_start, self.base_utf8 + rel_end);
        let utf16 = match &self.utf16_offsets {
            None => Utf16Range::new(self.base_utf16 + rel_start, self.base_utf16 + rel_end),
            Some(map) => Utf16Range::new(
                self.base_utf16 + map[rel_start],
                self.base_utf16 + map[rel_end],
            ),
        };
        SpanRange::new(utf8, utf16)
    }

    fn to_utf16(&self, rel_offset: usize) -> usize {
        match &self.utf16_offsets {
            None => self.base_utf16 + rel_offset,
            Some(map) => self.base_utf16 + map[rel_offset],
        }
    }
}

fn line_str(source: &str, line: LineSlice) -> &str {
    &source[line.content_start..line.content_end]
}

fn leading_spaces(s: &str) -> usize {
    s.bytes().take_while(|b| *b == b' ').count()
}

struct FenceOpen {
    fence_char: char,
    fence_len: usize,
    language: Option<String>,
}

fn parse_fence_open(line: &str) -> Option<FenceOpen> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = rest.chars().take_while(|c| *c == first).count();
    if fence_len < 3 {
        return None;
    }
    let info = rest[fence_len..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    let language = info
        .split_whitespace()
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(FenceOpen {
        fence_char: first,
        fence_len,
        language,
    })
}

fn is_fence_close(line: &str, fence_char: char, min_len: usize) -> bool {
    let indent = leading_spaces(line);
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let count = rest.chars().take_while(|c| *c == fence_char).count();
    if count < min_len {
        return false;
    }
    rest[count..].trim().is_empty()
}

fn is_thematic_break(line: &str) -> bool {
    let indent = leading_spaces(line);
    if indent > 3 {
        return false;
    }
    let rest = line[indent..].trim();
    if rest.is_empty() {
        return false;
    }
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in rest.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if ch != '-' && ch != '*' && ch != '_' {
            return false;
        }
        match marker {
            None => marker = Some(ch),
            Some(m) if m != ch => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

struct HeadingMatch {
    level: u8,
    prefix_end: usize,
    content_start: usize,
    content_end: usize,
    closing_start: Option<usize>,
}

fn parse_atx_heading(line: &str) -> Option<HeadingMatch> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let bytes = line.as_bytes();
    let mut hashes = 0usize;
    while indent + hashes < bytes.len() && bytes[indent + hashes] == b'#' {
        hashes += 1;
    }
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after_hashes = indent + hashes;
    if after_hashes < bytes.len() && bytes[after_hashes] != b' ' && bytes[after_hashes] != b'\t' {
        return None;
    }
    let mut content_start = after_hashes;
    while content_start < bytes.len()
        && (bytes[content_start] == b' ' || bytes[content_start] == b'\t')
    {
        content_start += 1;
    }
    let mut content_end = line.len();
    while content_end > content_start
        && (bytes[content_end - 1] == b' ' || bytes[content_end - 1] == b'\t')
    {
        content_end -= 1;
    }
    let mut closing_start = None;
    if content_end > content_start && bytes[content_end - 1] == b'#' {
        let mut trail = content_end;
        while trail > content_start && bytes[trail - 1] == b'#' {
            trail -= 1;
        }
        if trail == content_start || bytes[trail - 1] == b' ' || bytes[trail - 1] == b'\t' {
            closing_start = Some(trail);
            content_end = trail;
            while content_end > content_start
                && (bytes[content_end - 1] == b' ' || bytes[content_end - 1] == b'\t')
            {
                content_end -= 1;
            }
        }
    }
    Some(HeadingMatch {
        level: hashes as u8,
        prefix_end: content_start,
        content_start,
        content_end,
        closing_start,
    })
}

fn blockquote_prefix_len(line: &str) -> Option<usize> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let bytes = line.as_bytes();
    if bytes.get(indent) != Some(&b'>') {
        return None;
    }
    let mut end = indent + 1;
    if bytes.get(end) == Some(&b' ') || bytes.get(end) == Some(&b'\t') {
        end += 1;
    }
    Some(end)
}

fn parse_callout_header(after_quote: &str) -> Option<(String, usize, usize, Option<String>)> {
    let trimmed_start = after_quote.len() - after_quote.trim_start().len();
    let rest = &after_quote[trimmed_start..];
    if !rest.starts_with("[!") {
        return None;
    }
    let close_rel = rest[2..].find(']')?;
    let kind_raw = &rest[2..2 + close_rel];
    if kind_raw.is_empty()
        || !kind_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let marker_start = trimmed_start;
    let marker_end = trimmed_start + 2 + close_rel + 1;
    let title_raw = after_quote[marker_end..].trim();
    let title = if title_raw.is_empty() {
        None
    } else {
        Some(title_raw.to_owned())
    };
    Some((
        kind_raw.to_ascii_uppercase(),
        marker_start,
        marker_end,
        title,
    ))
}

fn split_table_cells_ranges(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    let mut end = bytes.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if start < end && bytes[start] == b'|' {
        start += 1;
    }
    if end > start && bytes[end - 1] == b'|' && (end < 2 || bytes[end - 2] != b'\\') {
        end -= 1;
    }

    let mut cells = Vec::new();
    let mut cell_start = start;
    let mut in_code_ticks = 0usize;
    let mut i = start;
    while i < end {
        if bytes[i] == b'\\' && i + 1 < end {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < end && bytes[i + count] == b'`' {
                count += 1;
            }
            if in_code_ticks == 0 {
                in_code_ticks = count;
            } else if in_code_ticks == count {
                in_code_ticks = 0;
            }
            i += count;
            continue;
        }
        if in_code_ticks == 0 && bytes[i] == b'|' {
            cells.push((cell_start, i));
            cell_start = i + 1;
        }
        i += 1;
    }
    cells.push((cell_start, end));
    cells
}

fn parse_table_delimiter(line: &str) -> Option<Vec<TableAlignment>> {
    if !line.contains('|') {
        return None;
    }
    let ranges = split_table_cells_ranges(line);
    if ranges.is_empty() {
        return None;
    }
    let mut alignments = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        let cell = line[s..e].trim();
        let left_colon = cell.starts_with(':');
        let right_colon = cell.ends_with(':');
        let prefix_len = usize::from(left_colon);
        let suffix_len = usize::from(right_colon);
        if cell.len() <= prefix_len + suffix_len {
            return None;
        }
        let inner = &cell[prefix_len..cell.len() - suffix_len];
        if !inner.bytes().all(|b| b == b'-') {
            return None;
        }
        let align = match (left_colon, right_colon) {
            (true, true) => TableAlignment::Center,
            (true, false) => TableAlignment::Left,
            (false, true) => TableAlignment::Right,
            (false, false) => TableAlignment::None,
        };
        alignments.push(align);
    }
    Some(alignments)
}

struct ListMatch {
    ordered: bool,
    marker_end: usize,
    checkbox_end: Option<usize>,
    checked: Option<bool>,
}

fn parse_list_marker(line: &str) -> Option<ListMatch> {
    let indent = leading_spaces(line);
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    let (ordered, marker_len) = if bytes
        .first()
        .is_some_and(|b| matches!(b, b'-' | b'*' | b'+'))
        && bytes.get(1).is_some_and(|b| *b == b' ' || *b == b'\t')
    {
        (false, 2usize)
    } else {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && digits <= 9
            && bytes.get(digits).is_some_and(|b| *b == b'.' || *b == b')')
            && bytes
                .get(digits + 1)
                .is_some_and(|b| *b == b' ' || *b == b'\t')
        {
            (true, digits + 2)
        } else {
            return None;
        }
    };

    let marker_end = indent + marker_len;
    let after = &line[marker_end..];
    if after.starts_with("[ ] ") || after.starts_with("[ ]\t") {
        return Some(ListMatch {
            ordered,
            marker_end,
            checkbox_end: Some(marker_end + 4),
            checked: Some(false),
        });
    }
    if after.starts_with("[x] ")
        || after.starts_with("[X] ")
        || after.starts_with("[x]\t")
        || after.starts_with("[X]\t")
    {
        return Some(ListMatch {
            ordered,
            marker_end,
            checkbox_end: Some(marker_end + 4),
            checked: Some(true),
        });
    }

    Some(ListMatch {
        ordered,
        marker_end,
        checkbox_end: None,
        checked: None,
    })
}

fn is_single_line_block_math(line: &str) -> Option<(usize, usize, usize, usize)> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let trimmed_end = line.trim_end().len();
    if trimmed_end < indent + 4 {
        return None;
    }
    let bytes = line.as_bytes();
    if bytes.get(indent..indent + 2) == Some(b"$$")
        && bytes.get(trimmed_end - 2..trimmed_end) == Some(b"$$")
    {
        let inner_start = indent + 2;
        let inner_end = trimmed_end - 2;
        return Some((indent, inner_start, inner_end, trimmed_end));
    }
    None
}

fn is_block_math_open(line: &str) -> Option<usize> {
    let indent = leading_spaces(line);
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    if rest.starts_with("$$") {
        Some(indent)
    } else {
        None
    }
}

fn is_block_math_close(line: &str) -> Option<(usize, usize)> {
    let trimmed_end = line.trim_end().len();
    if trimmed_end >= 2 && line.as_bytes()[trimmed_end - 2..trimmed_end] == *b"$$" {
        Some((trimmed_end - 2, trimmed_end))
    } else {
        None
    }
}

fn block_span_from_lines(lines: &[LineSlice], first: usize, last_incl: usize) -> SpanRange {
    SpanRange::new(
        ByteRange::new(lines[first].content_start, lines[last_incl].content_end),
        Utf16Range::new(lines[first].utf16_start, lines[last_incl].utf16_content_end),
    )
}

fn starts_special_block(source: &str, lines: &[LineSlice], idx: usize) -> bool {
    let line = line_str(source, lines[idx]);
    if line.trim().is_empty() {
        return true;
    }
    if parse_fence_open(line).is_some()
        || is_block_math_open(line).is_some()
        || parse_atx_heading(line).is_some()
        || blockquote_prefix_len(line).is_some()
        || is_thematic_break(line)
        || parse_list_marker(line).is_some()
    {
        return true;
    }
    if line.contains('|') && idx + 1 < lines.len() {
        let next_line = line_str(source, lines[idx + 1]);
        if let Some(aligns) = parse_table_delimiter(next_line)
            && split_table_cells_ranges(line).len() == aligns.len()
        {
            return true;
        }
    }
    false
}

fn parse_block(
    source: &str,
    lines: &[LineSlice],
    idx: usize,
    base_line: usize,
) -> (MarkdownBlock, usize) {
    let first_line = line_str(source, lines[idx]);

    if first_line.trim().is_empty() {
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::Blank,
                line_start: base_line + idx,
                line_end: base_line + idx + 1,
                range: block_span_from_lines(lines, idx, idx),
                spans: Vec::new(),
            },
            idx + 1,
        );
    }

    if let Some(fence) = parse_fence_open(first_line) {
        let open_mapper =
            LineMapper::new(first_line, lines[idx].content_start, lines[idx].utf16_start);
        let open_range = open_mapper.span_range(0, first_line.len());
        let mut syntax_ranges = vec![open_range];

        let mut end_idx = idx + 1;
        let mut closed = false;
        while end_idx < lines.len() {
            let candidate = line_str(source, lines[end_idx]);
            if is_fence_close(candidate, fence.fence_char, fence.fence_len) {
                let close_mapper = LineMapper::new(
                    candidate,
                    lines[end_idx].content_start,
                    lines[end_idx].utf16_start,
                );
                syntax_ranges.push(close_mapper.span_range(0, candidate.len()));
                closed = true;
                end_idx += 1;
                break;
            }
            end_idx += 1;
        }
        let last_incl = end_idx - 1;
        let block_range = block_span_from_lines(lines, idx, last_incl);
        let body_last = if closed { end_idx - 2 } else { last_incl };
        let content_range = if body_last > idx {
            Some(block_span_from_lines(lines, idx + 1, body_last))
        } else {
            None
        };

        let mut spans = vec![MarkdownSpan {
            kind: MarkdownSpanKind::FencedCode {
                language: fence.language,
                fence_char: fence.fence_char,
                fence_len: fence.fence_len,
            },
            range: block_range,
            content_range,
            syntax_ranges,
        }];
        if let Some(body_range) = content_range {
            spans.push(MarkdownSpan {
                kind: MarkdownSpanKind::CodeBody,
                range: body_range,
                content_range: Some(body_range),
                syntax_ranges: Vec::new(),
            });
        }
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::FencedCode,
                line_start: base_line + idx,
                line_end: base_line + end_idx,
                range: block_range,
                spans,
            },
            end_idx,
        );
    }

    if let Some((indent, inner_start, inner_end, close_end)) = is_single_line_block_math(first_line)
    {
        let mapper = LineMapper::new(first_line, lines[idx].content_start, lines[idx].utf16_start);
        let range = block_span_from_lines(lines, idx, idx);
        let content_range = Some(mapper.span_range(inner_start, inner_end));
        let syntax_ranges = vec![
            mapper.span_range(indent, indent + 2),
            mapper.span_range(close_end - 2, close_end),
        ];
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::BlockMath,
                line_start: base_line + idx,
                line_end: base_line + idx + 1,
                range,
                spans: vec![MarkdownSpan {
                    kind: MarkdownSpanKind::BlockMath,
                    range,
                    content_range,
                    syntax_ranges,
                }],
            },
            idx + 1,
        );
    }

    if let Some(indent) = is_block_math_open(first_line) {
        let open_mapper =
            LineMapper::new(first_line, lines[idx].content_start, lines[idx].utf16_start);
        let mut syntax_ranges = vec![open_mapper.span_range(indent, indent + 2)];
        let mut end_idx = idx + 1;
        let mut closed = false;
        while end_idx < lines.len() {
            let candidate = line_str(source, lines[end_idx]);
            if let Some((cs, ce)) = is_block_math_close(candidate) {
                let close_mapper = LineMapper::new(
                    candidate,
                    lines[end_idx].content_start,
                    lines[end_idx].utf16_start,
                );
                syntax_ranges.push(close_mapper.span_range(cs, ce));
                closed = true;
                end_idx += 1;
                break;
            }
            end_idx += 1;
        }
        let last_incl = end_idx - 1;
        let block_range = block_span_from_lines(lines, idx, last_incl);
        let body_last = if closed { end_idx - 2 } else { last_incl };
        let content_range = if body_last > idx {
            Some(block_span_from_lines(lines, idx + 1, body_last))
        } else {
            None
        };
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::BlockMath,
                line_start: base_line + idx,
                line_end: base_line + end_idx,
                range: block_range,
                spans: vec![MarkdownSpan {
                    kind: MarkdownSpanKind::BlockMath,
                    range: block_range,
                    content_range,
                    syntax_ranges,
                }],
            },
            end_idx,
        );
    }

    if let Some(heading) = parse_atx_heading(first_line) {
        let mapper = LineMapper::new(first_line, lines[idx].content_start, lines[idx].utf16_start);
        let range = block_span_from_lines(lines, idx, idx);
        let mut syntax_ranges = vec![mapper.span_range(0, heading.prefix_end)];
        if let Some(cs) = heading.closing_start {
            syntax_ranges.push(mapper.span_range(cs, first_line.len()));
        }
        let content_range = Some(mapper.span_range(heading.content_start, heading.content_end));
        let mut spans = vec![MarkdownSpan {
            kind: MarkdownSpanKind::Heading {
                level: heading.level,
            },
            range,
            content_range,
            syntax_ranges,
        }];
        parse_inline_spans(
            first_line,
            &mapper,
            heading.content_start,
            heading.content_end,
            &mut spans,
        );
        sort_spans(&mut spans);
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::Heading,
                line_start: base_line + idx,
                line_end: base_line + idx + 1,
                range,
                spans,
            },
            idx + 1,
        );
    }

    if is_thematic_break(first_line) {
        let range = block_span_from_lines(lines, idx, idx);
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::ThematicBreak,
                line_start: base_line + idx,
                line_end: base_line + idx + 1,
                range,
                spans: vec![MarkdownSpan {
                    kind: MarkdownSpanKind::ThematicBreak,
                    range,
                    content_range: None,
                    syntax_ranges: vec![range],
                }],
            },
            idx + 1,
        );
    }

    if blockquote_prefix_len(first_line).is_some() {
        let mut end_idx = idx + 1;
        while end_idx < lines.len()
            && blockquote_prefix_len(line_str(source, lines[end_idx])).is_some()
        {
            end_idx += 1;
        }
        let last_incl = end_idx - 1;
        let block_range = block_span_from_lines(lines, idx, last_incl);
        let first_prefix = blockquote_prefix_len(first_line).unwrap_or(0);
        let callout = parse_callout_header(&first_line[first_prefix..]);

        let mut syntax_ranges = Vec::new();
        let mut inner_spans = Vec::new();
        for (offset, line_slice) in lines[idx..end_idx].iter().enumerate() {
            let line = line_str(source, *line_slice);
            let mapper = LineMapper::new(line, line_slice.content_start, line_slice.utf16_start);
            let prefix_end = blockquote_prefix_len(line).unwrap_or(0);
            syntax_ranges.push(mapper.span_range(0, prefix_end));

            let mut inline_start = prefix_end;
            if offset == 0
                && let Some((_, ms, me, _)) = &callout
            {
                syntax_ranges.push(mapper.span_range(prefix_end + ms, prefix_end + me));
                inline_start = prefix_end + me;
            }
            if inline_start < line.len() {
                parse_inline_spans(line, &mapper, inline_start, line.len(), &mut inner_spans);
            }
        }

        let (block_kind, span_kind) = match callout {
            Some((kind, _, _, title)) => (
                MarkdownBlockKind::Callout,
                MarkdownSpanKind::Callout { kind, title },
            ),
            None => (MarkdownBlockKind::Blockquote, MarkdownSpanKind::Blockquote),
        };
        let mut spans = vec![MarkdownSpan {
            kind: span_kind,
            range: block_range,
            content_range: None,
            syntax_ranges,
        }];
        spans.extend(inner_spans);
        sort_spans(&mut spans);

        return (
            MarkdownBlock {
                kind: block_kind,
                line_start: base_line + idx,
                line_end: base_line + end_idx,
                range: block_range,
                spans,
            },
            end_idx,
        );
    }

    if first_line.contains('|') && idx + 1 < lines.len() {
        let second_line = line_str(source, lines[idx + 1]);
        if let Some(alignments) = parse_table_delimiter(second_line) {
            let header_cells = split_table_cells_ranges(first_line);
            if header_cells.len() == alignments.len() {
                let mut end_idx = idx + 2;
                while end_idx < lines.len() {
                    let row_line = line_str(source, lines[end_idx]);
                    if !row_line.contains('|') || starts_special_block(source, lines, end_idx) {
                        break;
                    }
                    end_idx += 1;
                }
                let last_incl = end_idx - 1;
                let block_range = block_span_from_lines(lines, idx, last_incl);
                let mut spans = vec![MarkdownSpan {
                    kind: MarkdownSpanKind::Table {
                        alignments: alignments.clone(),
                    },
                    range: block_range,
                    content_range: None,
                    syntax_ranges: Vec::new(),
                }];

                for (row_offset, line_slice) in lines[idx..end_idx].iter().enumerate() {
                    let line = line_str(source, *line_slice);
                    let mapper =
                        LineMapper::new(line, line_slice.content_start, line_slice.utf16_start);
                    let row_range = mapper.span_range(0, line.len());
                    let is_header = row_offset == 0;
                    let is_delimiter = row_offset == 1;
                    spans.push(MarkdownSpan {
                        kind: MarkdownSpanKind::TableRow {
                            is_header,
                            is_delimiter,
                        },
                        range: row_range,
                        content_range: None,
                        syntax_ranges: if is_delimiter {
                            vec![row_range]
                        } else {
                            Vec::new()
                        },
                    });

                    if !is_delimiter {
                        for (col_idx, (cs, ce)) in
                            split_table_cells_ranges(line).into_iter().enumerate()
                        {
                            let align = alignments
                                .get(col_idx)
                                .copied()
                                .unwrap_or(TableAlignment::None);
                            let cell_range = mapper.span_range(cs, ce);
                            spans.push(MarkdownSpan {
                                kind: MarkdownSpanKind::TableCell {
                                    column: col_idx,
                                    alignment: align,
                                    is_header,
                                },
                                range: cell_range,
                                content_range: Some(cell_range),
                                syntax_ranges: Vec::new(),
                            });
                            parse_inline_spans(line, &mapper, cs, ce, &mut spans);
                        }
                    }
                }
                sort_spans(&mut spans);
                return (
                    MarkdownBlock {
                        kind: MarkdownBlockKind::Table,
                        line_start: base_line + idx,
                        line_end: base_line + end_idx,
                        range: block_range,
                        spans,
                    },
                    end_idx,
                );
            }
        }
    }

    if parse_list_marker(first_line).is_some() {
        let mut end_idx = idx;
        let mut spans = Vec::new();
        while end_idx < lines.len() {
            let line = line_str(source, lines[end_idx]);
            if let Some(m) = parse_list_marker(line) {
                let mapper = LineMapper::new(
                    line,
                    lines[end_idx].content_start,
                    lines[end_idx].utf16_start,
                );
                let range = mapper.span_range(0, line.len());
                let content_start = m.checkbox_end.unwrap_or(m.marker_end);
                let mut syntax_ranges = vec![mapper.span_range(0, m.marker_end)];
                if let Some(cb_end) = m.checkbox_end {
                    syntax_ranges.push(mapper.span_range(m.marker_end, cb_end));
                }
                let content_range = Some(mapper.span_range(content_start, line.len()));
                spans.push(MarkdownSpan {
                    kind: MarkdownSpanKind::ListItem {
                        ordered: m.ordered,
                        checked: m.checked,
                    },
                    range,
                    content_range,
                    syntax_ranges,
                });
                parse_inline_spans(line, &mapper, content_start, line.len(), &mut spans);
                end_idx += 1;
            } else if end_idx > idx
                && leading_spaces(line) >= 2
                && !line.trim().is_empty()
                && !starts_special_block(source, lines, end_idx)
            {
                let mapper = LineMapper::new(
                    line,
                    lines[end_idx].content_start,
                    lines[end_idx].utf16_start,
                );
                parse_inline_spans(line, &mapper, 0, line.len(), &mut spans);
                end_idx += 1;
            } else {
                break;
            }
        }
        sort_spans(&mut spans);
        let block_range = block_span_from_lines(lines, idx, end_idx - 1);
        return (
            MarkdownBlock {
                kind: MarkdownBlockKind::List,
                line_start: base_line + idx,
                line_end: base_line + end_idx,
                range: block_range,
                spans,
            },
            end_idx,
        );
    }

    let mut end_idx = idx + 1;
    while end_idx < lines.len() && !starts_special_block(source, lines, end_idx) {
        end_idx += 1;
    }
    let mut spans = Vec::new();
    for line_slice in &lines[idx..end_idx] {
        let line = line_str(source, *line_slice);
        let mapper = LineMapper::new(line, line_slice.content_start, line_slice.utf16_start);
        parse_inline_spans(line, &mapper, 0, line.len(), &mut spans);
    }
    sort_spans(&mut spans);
    let block_range = block_span_from_lines(lines, idx, end_idx - 1);
    (
        MarkdownBlock {
            kind: MarkdownBlockKind::Paragraph,
            line_start: base_line + idx,
            line_end: base_line + end_idx,
            range: block_range,
            spans,
        },
        end_idx,
    )
}

fn sort_spans(spans: &mut [MarkdownSpan]) {
    spans.sort_by(|a, b| {
        a.range
            .utf8
            .start
            .cmp(&b.range.utf8.start)
            .then_with(|| b.range.utf8.end.cmp(&a.range.utf8.end))
    });
}

fn is_ascii_punct(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'"'
            | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b':'
            | b';'
            | b'<'
            | b'='
            | b'>'
            | b'?'
            | b'@'
            | b'['
            | b'\\'
            | b']'
            | b'^'
            | b'_'
            | b'`'
            | b'{'
            | b'|'
            | b'}'
            | b'~'
    )
}

fn char_before(s: &str, idx: usize) -> Option<char> {
    s[..idx].chars().next_back()
}

fn char_at(s: &str, idx: usize) -> Option<char> {
    s[idx..].chars().next()
}

const MAX_INLINE_NESTING_DEPTH: usize = 32;
const MAX_LINK_PAREN_DEPTH: usize = 32;
const MAX_DELIMITER_SCAN_BYTES: usize = 16_384;
const MIN_INLINE_SCAN_BUDGET: usize = 8_192;
const MAX_INLINE_SCAN_BUDGET: usize = 1_048_576;
const INLINE_SCAN_BUDGET_FACTOR: usize = 8;

struct InlineScanBudget {
    remaining: usize,
}

impl InlineScanBudget {
    fn for_span(len: usize) -> Self {
        Self {
            remaining: len
                .saturating_mul(INLINE_SCAN_BUDGET_FACTOR)
                .clamp(MIN_INLINE_SCAN_BUDGET, MAX_INLINE_SCAN_BUDGET),
        }
    }

    fn try_step(&mut self, steps: usize) -> bool {
        if self.remaining < steps {
            self.remaining = 0;
            return false;
        }
        self.remaining -= steps;
        true
    }

    fn is_exhausted(&self) -> bool {
        self.remaining == 0
    }
}

fn find_inline_code_end(
    line: &str,
    after_open: usize,
    end: usize,
    tick_count: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    let bytes = line.as_bytes();
    let scan_limit = end.min(after_open.saturating_add(MAX_DELIMITER_SCAN_BYTES));
    let mut i = after_open;
    while i < scan_limit {
        if !budget.try_step(1) {
            return None;
        }
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < end && bytes[i + count] == b'`' {
                count += 1;
            }
            if count > 1 && !budget.try_step(count - 1) {
                return None;
            }
            if count == tick_count {
                return Some(i);
            }
            i += count;
        } else {
            i += 1;
        }
    }
    None
}

fn find_inline_math_end(
    line: &str,
    after_open: usize,
    end: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    let bytes = line.as_bytes();
    let scan_limit = end.min(after_open.saturating_add(MAX_DELIMITER_SCAN_BYTES));
    let mut i = after_open;
    while i < scan_limit {
        if !budget.try_step(1) {
            return None;
        }
        if bytes[i] == b'\\' && i + 1 < end {
            let adv = 1 + char_at(line, i + 1).map_or(1, char::len_utf8);
            i += adv;
            continue;
        }
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < end && bytes[i + count] == b'`' {
                count += 1;
            }
            if count > 1 && !budget.try_step(count - 1) {
                return None;
            }
            if let Some(close) = find_inline_code_end(line, i + count, end, count, budget) {
                i = close + count;
                continue;
            }
            i += count;
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < end && bytes[i + 1] == b'$' {
                let _ = budget.try_step(1);
                i += 2;
                continue;
            }
            let prev_is_ws = bytes[i - 1].is_ascii_whitespace();
            let next_is_digit = i + 1 < end && bytes[i + 1].is_ascii_digit();
            if !prev_is_ws && !next_is_digit && i > after_open {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_wikilink_parts(raw: &str) -> (String, Option<String>, Option<String>, Option<usize>) {
    let (target_part, alias_part, pipe_offset) = match raw.find('|') {
        Some(idx) => (&raw[..idx], Some(raw[idx + 1..].to_owned()), Some(idx)),
        None => (raw, None, None),
    };
    let (target_id, anchor) = match target_part.find('#') {
        Some(idx) => (
            target_part[..idx].trim().to_owned(),
            Some(target_part[idx + 1..].trim().to_owned()).filter(|s| !s.is_empty()),
        ),
        None => (target_part.trim().to_owned(), None),
    };
    (target_id, anchor, alias_part, pipe_offset)
}

fn find_closing_double_bracket(
    line: &str,
    start: usize,
    end: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    let bytes = line.as_bytes();
    let scan_limit = end.min(start.saturating_add(MAX_DELIMITER_SCAN_BYTES));
    let mut i = start;
    while i + 1 < scan_limit {
        if !budget.try_step(1) {
            return None;
        }
        if bytes[i] == b'[' {
            return None;
        }
        if bytes[i] == b']' {
            if bytes[i + 1] == b']' {
                return Some(i);
            }
            return None;
        }
        i += 1;
    }
    None
}

fn find_closing_bracket(
    line: &str,
    open_bracket: usize,
    end: usize,
    max_depth: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    if max_depth == 0 {
        return None;
    }
    let bytes = line.as_bytes();
    let scan_limit = end.min(open_bracket.saturating_add(MAX_DELIMITER_SCAN_BYTES));
    let mut depth = 0usize;
    let mut i = open_bracket;
    while i < scan_limit {
        if !budget.try_step(1) {
            return None;
        }
        if bytes[i] == b'\\' && i + 1 < end {
            let adv = 1 + char_at(line, i + 1).map_or(1, char::len_utf8);
            i += adv;
            continue;
        }
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < end && bytes[i + count] == b'`' {
                count += 1;
            }
            if count > 1 && !budget.try_step(count - 1) {
                return None;
            }
            if let Some(close) = find_inline_code_end(line, i + count, end, count, budget) {
                i = close + count;
                continue;
            }
            i += count;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
            if depth > max_depth {
                return None;
            }
        } else if bytes[i] == b']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_autolink_close(
    line: &str,
    start: usize,
    end: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    let mut scanned = 0usize;
    for (rel_idx, ch) in line[start..end].char_indices() {
        if scanned >= MAX_DELIMITER_SCAN_BYTES || !budget.try_step(1) {
            return None;
        }
        if ch == '>' {
            return Some(start + rel_idx);
        }
        if ch == '<' || ch.is_whitespace() {
            return None;
        }
        scanned += ch.len_utf8();
    }
    None
}

fn parse_link_destination(raw_inside_parens: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw_inside_parens.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('<') {
        let close = trimmed.find('>')?;
        let url = trimmed[1..close].trim().to_owned();
        let after_gt = &trimmed[close + 1..];
        if !after_gt.is_empty() && !after_gt.starts_with(char::is_whitespace) {
            return None;
        }
        let rest = after_gt.trim();
        let title = if rest.is_empty() {
            None
        } else {
            Some(parse_optional_title(rest)?)
        };
        return Some((url, title));
    }
    let mut split_at = trimmed.len();
    for (idx, ch) in trimmed.char_indices() {
        if ch.is_whitespace() {
            split_at = idx;
            break;
        }
    }
    let url = trimmed[..split_at].to_owned();
    let rest = trimmed[split_at..].trim();
    let title = if rest.is_empty() {
        None
    } else {
        Some(parse_optional_title(rest)?)
    };
    Some((url, title))
}

fn parse_optional_title(rest: &str) -> Option<String> {
    if rest.len() < 2 {
        return None;
    }
    let quote = rest.chars().next()?;
    if (quote != '"' && quote != '\'') || !rest.ends_with(quote) {
        return None;
    }
    let inner_end = rest.len() - 1;
    let mut i = 1usize;
    while let Some(ch) = rest[i..inner_end].chars().next() {
        if ch == '\\' {
            if let Some(escaped) = rest[i + 1..inner_end].chars().next() {
                i += 1 + escaped.len_utf8();
                continue;
            }
            return None;
        }
        if ch == quote {
            return None;
        }
        i += ch.len_utf8();
    }
    Some(rest[1..inner_end].to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkDestScanState {
    LeadingWs,
    AngleDest,
    AfterAngleDest,
    BareDest,
    TitleReady,
    InTitle(char),
    Trailing,
}

fn find_link_paren_close(
    line: &str,
    open_paren: usize,
    end: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    if open_paren >= end || line.as_bytes()[open_paren] != b'(' {
        return None;
    }
    let mut depth = 1usize;
    let mut state = LinkDestScanState::LeadingWs;
    let mut i = open_paren + 1;
    let mut scanned = 0usize;
    while let Some(ch) = line[i..end].chars().next() {
        if scanned >= MAX_DELIMITER_SCAN_BYTES || !budget.try_step(1) {
            return None;
        }
        let ch_len = ch.len_utf8();
        scanned += ch_len;
        if ch == '\\' {
            if let Some(escaped) = line[i + 1..end].chars().next() {
                if state == LinkDestScanState::LeadingWs {
                    state = LinkDestScanState::BareDest;
                }
                let esc_len = escaped.len_utf8();
                scanned += esc_len;
                i += 1 + esc_len;
                continue;
            }
            return None;
        }
        match state {
            LinkDestScanState::InTitle(q) => {
                if ch == q {
                    state = LinkDestScanState::Trailing;
                }
            }
            LinkDestScanState::AngleDest => {
                if ch == '>' {
                    state = LinkDestScanState::AfterAngleDest;
                }
            }
            LinkDestScanState::LeadingWs => {
                if ch.is_whitespace() {
                    i += ch_len;
                    continue;
                }
                if ch == '<' {
                    state = LinkDestScanState::AngleDest;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                } else {
                    if ch == '(' {
                        depth += 1;
                    }
                    state = LinkDestScanState::BareDest;
                }
            }
            LinkDestScanState::AfterAngleDest => {
                if ch.is_whitespace() {
                    state = LinkDestScanState::TitleReady;
                    i += ch_len;
                    continue;
                }
                if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                } else {
                    if ch == '(' {
                        depth += 1;
                    }
                    state = LinkDestScanState::Trailing;
                }
            }
            LinkDestScanState::BareDest => {
                if ch.is_whitespace() {
                    if depth == 1 {
                        state = LinkDestScanState::TitleReady;
                    }
                    i += ch_len;
                    continue;
                }
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
            }
            LinkDestScanState::TitleReady => {
                if ch.is_whitespace() {
                    i += ch_len;
                    continue;
                }
                if ch == '"' || ch == '\'' {
                    state = LinkDestScanState::InTitle(ch);
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                } else {
                    if ch == '(' {
                        depth += 1;
                    }
                    state = LinkDestScanState::Trailing;
                }
            }
            LinkDestScanState::Trailing => {
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
            }
        }
        if depth > MAX_LINK_PAREN_DEPTH {
            return None;
        }
        i += ch_len;
    }
    None
}

fn find_emphasis_close(
    line: &str,
    after_open: usize,
    end: usize,
    delim: u8,
    delim_len: usize,
    budget: &mut InlineScanBudget,
) -> Option<usize> {
    let bytes = line.as_bytes();
    let scan_limit = end.min(after_open.saturating_add(MAX_DELIMITER_SCAN_BYTES));
    let mut i = after_open;
    while i < scan_limit {
        if !budget.try_step(1) {
            return None;
        }
        if bytes[i] == b'\\' && i + 1 < end {
            let adv = 1 + char_at(line, i + 1).map_or(1, char::len_utf8);
            i += adv;
            continue;
        }
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < end && bytes[i + count] == b'`' {
                count += 1;
            }
            if count > 1 && !budget.try_step(count - 1) {
                return None;
            }
            if let Some(close) = find_inline_code_end(line, i + count, end, count, budget) {
                i = close + count;
                continue;
            }
            i += count;
            continue;
        }
        if bytes[i] == delim {
            let mut run = 0usize;
            while i + run < end && bytes[i + run] == delim {
                run += 1;
            }
            if run > 1 && !budget.try_step(run - 1) {
                return None;
            }
            if run == delim_len && i > after_open {
                let prev_ws = char_before(line, i).is_some_and(char::is_whitespace);
                let next_alnum = char_at(line, i + run).is_some_and(char::is_alphanumeric);
                let valid = if delim == b'_' {
                    !prev_ws && !next_alnum
                } else {
                    !prev_ws
                };
                if valid {
                    return Some(i);
                }
            }
            i += run;
            continue;
        }
        i += 1;
    }
    None
}

fn is_typica_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn parse_inline_spans(
    line: &str,
    mapper: &LineMapper,
    start: usize,
    end: usize,
    out: &mut Vec<MarkdownSpan>,
) {
    let mut budget = InlineScanBudget::for_span(end.saturating_sub(start));
    parse_inline_spans_with_budget(line, mapper, start, end, 0, &mut budget, out);
    let _ = mapper.to_utf16(end);
}

fn parse_inline_spans_with_budget(
    line: &str,
    mapper: &LineMapper,
    start: usize,
    end: usize,
    depth: usize,
    budget: &mut InlineScanBudget,
    out: &mut Vec<MarkdownSpan>,
) {
    if depth >= MAX_INLINE_NESTING_DEPTH || budget.is_exhausted() {
        return;
    }
    let remaining_depth = MAX_INLINE_NESTING_DEPTH - depth;
    let bytes = line.as_bytes();
    let mut i = start;

    while i < end {
        if !budget.try_step(1) {
            break;
        }
        if bytes[i] == b'\\' && i + 1 < end && is_ascii_punct(bytes[i + 1]) {
            i += 2;
            continue;
        }

        if bytes[i] == b'`' {
            let mut tick_count = 0usize;
            while i + tick_count < end && bytes[i + tick_count] == b'`' {
                tick_count += 1;
            }
            if tick_count > 1 && !budget.try_step(tick_count - 1) {
                break;
            }
            if let Some(close_pos) =
                find_inline_code_end(line, i + tick_count, end, tick_count, budget)
            {
                let content_start = i + tick_count;
                let full_end = close_pos + tick_count;
                out.push(MarkdownSpan {
                    kind: MarkdownSpanKind::InlineCode,
                    range: mapper.span_range(i, full_end),
                    content_range: Some(mapper.span_range(content_start, close_pos)),
                    syntax_ranges: vec![
                        mapper.span_range(i, content_start),
                        mapper.span_range(close_pos, full_end),
                    ],
                });
                i = full_end;
                continue;
            }
            i += tick_count;
            continue;
        }

        if bytes[i] == b'$' {
            if i + 1 < end && bytes[i + 1] == b'$' {
                i += 2;
                continue;
            }
            if i + 1 < end
                && !bytes[i + 1].is_ascii_whitespace()
                && let Some(close_pos) = find_inline_math_end(line, i + 1, end, budget)
            {
                out.push(MarkdownSpan {
                    kind: MarkdownSpanKind::InlineMath,
                    range: mapper.span_range(i, close_pos + 1),
                    content_range: Some(mapper.span_range(i + 1, close_pos)),
                    syntax_ranges: vec![
                        mapper.span_range(i, i + 1),
                        mapper.span_range(close_pos, close_pos + 1),
                    ],
                });
                i = close_pos + 1;
                continue;
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'!'
            && i + 2 < end
            && bytes[i + 1] == b'['
            && bytes[i + 2] == b'['
            && let Some(close_pos) = find_closing_double_bracket(line, i + 3, end, budget)
        {
            let raw = &line[i + 3..close_pos];
            let (target_id, anchor, alias, pipe_offset) = parse_wikilink_parts(raw);
            if !target_id.is_empty() {
                let full_end = close_pos + 2;
                let mut syntax_ranges = vec![
                    mapper.span_range(i, i + 3),
                    mapper.span_range(close_pos, full_end),
                ];
                let content_range = if let Some(po) = pipe_offset {
                    syntax_ranges.push(mapper.span_range(i + 3, i + 3 + po + 1));
                    Some(mapper.span_range(i + 3 + po + 1, close_pos))
                } else {
                    Some(mapper.span_range(i + 3, close_pos))
                };
                out.push(MarkdownSpan {
                    kind: MarkdownSpanKind::Embed {
                        target_id,
                        anchor,
                        alias,
                    },
                    range: mapper.span_range(i, full_end),
                    content_range,
                    syntax_ranges,
                });
                i = full_end;
                continue;
            }
        }

        if i + 1 < end
            && bytes[i] == b'['
            && bytes[i + 1] == b'['
            && let Some(close_pos) = find_closing_double_bracket(line, i + 2, end, budget)
        {
            let raw = &line[i + 2..close_pos];
            let (target_id, anchor, alias, pipe_offset) = parse_wikilink_parts(raw);
            if !target_id.is_empty() {
                let full_end = close_pos + 2;
                let mut syntax_ranges = vec![
                    mapper.span_range(i, i + 2),
                    mapper.span_range(close_pos, full_end),
                ];
                let content_range = if let Some(po) = pipe_offset {
                    syntax_ranges.push(mapper.span_range(i + 2, i + 2 + po + 1));
                    Some(mapper.span_range(i + 2 + po + 1, close_pos))
                } else {
                    Some(mapper.span_range(i + 2, close_pos))
                };
                out.push(MarkdownSpan {
                    kind: MarkdownSpanKind::WikiLink {
                        target_id,
                        anchor,
                        alias,
                    },
                    range: mapper.span_range(i, full_end),
                    content_range,
                    syntax_ranges,
                });
                i = full_end;
                continue;
            }
        }

        if bytes[i] == b'!'
            && i + 1 < end
            && bytes[i + 1] == b'['
            && let Some(close_bracket) =
                find_closing_bracket(line, i + 1, end, remaining_depth, budget)
            && bytes.get(close_bracket + 1) == Some(&b'(')
            && let Some(close_paren) = find_link_paren_close(line, close_bracket + 1, end, budget)
            && let Some((url, title)) =
                parse_link_destination(&line[close_bracket + 2..close_paren])
        {
            let alt = line[i + 2..close_bracket].to_owned();
            let full_end = close_paren + 1;
            out.push(MarkdownSpan {
                kind: MarkdownSpanKind::Image { url, alt, title },
                range: mapper.span_range(i, full_end),
                content_range: Some(mapper.span_range(i + 2, close_bracket)),
                syntax_ranges: vec![
                    mapper.span_range(i, i + 2),
                    mapper.span_range(close_bracket, full_end),
                ],
            });
            i = full_end;
            continue;
        }

        if bytes[i] == b'['
            && let Some(close_bracket) = find_closing_bracket(line, i, end, remaining_depth, budget)
            && bytes.get(close_bracket + 1) == Some(&b'(')
            && let Some(close_paren) = find_link_paren_close(line, close_bracket + 1, end, budget)
            && let Some((url, title)) =
                parse_link_destination(&line[close_bracket + 2..close_paren])
        {
            let full_end = close_paren + 1;
            out.push(MarkdownSpan {
                kind: MarkdownSpanKind::Link { url, title },
                range: mapper.span_range(i, full_end),
                content_range: Some(mapper.span_range(i + 1, close_bracket)),
                syntax_ranges: vec![
                    mapper.span_range(i, i + 1),
                    mapper.span_range(close_bracket, full_end),
                ],
            });
            parse_inline_spans_with_budget(
                line,
                mapper,
                i + 1,
                close_bracket,
                depth + 1,
                budget,
                out,
            );
            i = full_end;
            continue;
        }

        if bytes[i] == b'<'
            && let Some(gt_pos) = find_autolink_close(line, i + 1, end, budget)
        {
            let inner = &line[i + 1..gt_pos];
            if !inner.chars().any(char::is_whitespace) {
                if let Some(target) = inner.strip_prefix("typica://item/") {
                    if !target.is_empty() && target.bytes().all(is_typica_id_byte) {
                        let full_end = gt_pos + 1;
                        out.push(MarkdownSpan {
                            kind: MarkdownSpanKind::TypicaUri {
                                target_id: target.to_owned(),
                            },
                            range: mapper.span_range(i, full_end),
                            content_range: Some(mapper.span_range(i + 1, gt_pos)),
                            syntax_ranges: vec![
                                mapper.span_range(i, i + 1),
                                mapper.span_range(gt_pos, full_end),
                            ],
                        });
                        i = full_end;
                        continue;
                    }
                } else if inner.starts_with("https://") || inner.starts_with("http://") {
                    let full_end = gt_pos + 1;
                    out.push(MarkdownSpan {
                        kind: MarkdownSpanKind::Autolink {
                            url: inner.to_owned(),
                        },
                        range: mapper.span_range(i, full_end),
                        content_range: Some(mapper.span_range(i + 1, gt_pos)),
                        syntax_ranges: vec![
                            mapper.span_range(i, i + 1),
                            mapper.span_range(gt_pos, full_end),
                        ],
                    });
                    i = full_end;
                    continue;
                }
            }
        }

        if line[i..end].starts_with("typica://item/") {
            let id_start = i + "typica://item/".len();
            let mut id_end = id_start;
            while id_end < end && is_typica_id_byte(bytes[id_end]) {
                id_end += 1;
            }
            if id_end > id_start {
                let target_id = line[id_start..id_end].to_owned();
                out.push(MarkdownSpan {
                    kind: MarkdownSpanKind::TypicaUri { target_id },
                    range: mapper.span_range(i, id_end),
                    content_range: Some(mapper.span_range(id_start, id_end)),
                    syntax_ranges: Vec::new(),
                });
                i = id_end;
                continue;
            }
        }

        if bytes[i] == b'*'
            || bytes[i] == b'_'
            || (bytes[i] == b'~' && bytes.get(i + 1) == Some(&b'~'))
        {
            let delim = bytes[i];
            let mut run = 0usize;
            while i + run < end && bytes[i + run] == delim {
                run += 1;
            }
            if run > 1 && !budget.try_step(run - 1) {
                break;
            }
            let target_len = if delim == b'~' { 2 } else { run.min(3) };
            let prev_alnum = char_before(line, i).is_some_and(char::is_alphanumeric);
            let next_ws = char_at(line, i + run).is_some_and(char::is_whitespace);
            let can_open = if delim == b'_' {
                !prev_alnum && !next_ws
            } else {
                !next_ws
            };

            if can_open
                && run == target_len
                && let Some(close_pos) =
                    find_emphasis_close(line, i + target_len, end, delim, target_len, budget)
            {
                let kind = match (delim, target_len) {
                    (b'~', 2) => MarkdownSpanKind::Strikethrough,
                    (_, 3) => MarkdownSpanKind::StrongEmphasis,
                    (_, 2) => MarkdownSpanKind::Strong,
                    _ => MarkdownSpanKind::Emphasis,
                };
                let content_start = i + target_len;
                let full_end = close_pos + target_len;
                out.push(MarkdownSpan {
                    kind,
                    range: mapper.span_range(i, full_end),
                    content_range: Some(mapper.span_range(content_start, close_pos)),
                    syntax_ranges: vec![
                        mapper.span_range(i, content_start),
                        mapper.span_range(close_pos, full_end),
                    ],
                });
                parse_inline_spans_with_budget(
                    line,
                    mapper,
                    content_start,
                    close_pos,
                    depth + 1,
                    budget,
                    out,
                );
                i = full_end;
                continue;
            }
            i += run;
            continue;
        }

        if let Some(ch) = char_at(line, i) {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
}

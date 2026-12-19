use typica_formats::{MarkdownDocument, MarkdownSpanKind};
use typica_theme::ResolvedTheme;

pub const MAX_LIVE_PREVIEW_BYTES: usize = 262_144;
pub const MAX_DECORATOR_TAGS: usize = 4_096;
pub const MAX_CJK_AUTO_SPACING_BOUNDARIES: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarkdownTagKind {
    Heading(u8),
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    CodeBlock,
    Link,
    Blockquote,
    Callout,
    Math,
    ThematicBreak,
    Table,
    ListMarker,
    SyntaxMuted,
    SyntaxRevealed,
    CjkLatinSpacing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownTagRun {
    pub kind: MarkdownTagKind,
    pub utf8_start: usize,
    pub utf8_end: usize,
    pub char_start: usize,
    pub char_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownDecoratorPlan {
    pub tags: Vec<MarkdownTagRun>,
    pub suspended_for_preedit: bool,
    pub skipped_due_to_size: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoundaryCharClass {
    Cjk,
    LatinOrDigit,
}

fn classify_cjk_latin_char(ch: char) -> Option<BoundaryCharClass> {
    let v = ch as u32;
    if (0x4E00..=0x9FFF).contains(&v)
        || (0x3400..=0x4DBF).contains(&v)
        || (0x20000..=0x2EBE0).contains(&v)
        || (0xF900..=0xFAFF).contains(&v)
        || (0x3040..=0x309F).contains(&v)
        || (0x30A0..=0x30FF).contains(&v)
        || (0x3100..=0x312F).contains(&v)
        || (0xAC00..=0xD7AF).contains(&v)
        || (0x1100..=0x11FF).contains(&v)
    {
        return Some(BoundaryCharClass::Cjk);
    }
    if (0x30..=0x39).contains(&v)
        || (0x41..=0x5A).contains(&v)
        || (0x61..=0x7A).contains(&v)
        || ((0xC0..=0xFF).contains(&v) && v != 0xD7 && v != 0xF7)
        || (0x100..=0x24F).contains(&v)
    {
        return Some(BoundaryCharClass::LatinOrDigit);
    }
    None
}

pub fn cjk_latin_boundary_byte_ranges(source: &str, limit: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut prev: Option<(usize, usize, BoundaryCharClass)> = None;
    for (byte_idx, ch) in source.char_indices() {
        let end_idx = byte_idx + ch.len_utf8();
        let current = classify_cjk_latin_char(ch);
        if let (Some((p_start, p_end, prev_cls)), Some(curr_cls)) = (prev, current)
            && ((prev_cls == BoundaryCharClass::Cjk && curr_cls == BoundaryCharClass::LatinOrDigit)
                || (prev_cls == BoundaryCharClass::LatinOrDigit
                    && curr_cls == BoundaryCharClass::Cjk))
        {
            out.push((p_start, p_end));
            if out.len() >= limit {
                break;
            }
        }
        prev = current.map(|cls| (byte_idx, end_idx, cls));
    }
    out
}

fn build_byte_to_char_table(source: &str) -> Vec<usize> {
    let mut table = vec![0usize; source.len() + 1];
    let mut char_idx = 0usize;
    for (byte_idx, ch) in source.char_indices() {
        let len = ch.len_utf8();
        for slot in &mut table[byte_idx..byte_idx + len] {
            *slot = char_idx;
        }
        char_idx += 1;
    }
    table[source.len()] = char_idx;
    table
}

fn compute_line_ranges(source: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (idx, b) in source.bytes().enumerate() {
        if b == b'\n' {
            ranges.push((start, idx + 1));
            start = idx + 1;
        }
    }
    if start <= source.len() {
        ranges.push((start, source.len()));
    }
    ranges
}

fn line_index_for_byte(offset: usize, line_ranges: &[(usize, usize)]) -> usize {
    if line_ranges.is_empty() {
        return 0;
    }
    match line_ranges.binary_search_by(|&(start, end)| {
        if offset < start {
            std::cmp::Ordering::Greater
        } else if offset >= end && end < line_ranges.last().map_or(0, |r| r.1) {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(idx) => idx,
        Err(idx) => idx.min(line_ranges.len().saturating_sub(1)),
    }
}

fn span_overlaps_active_lines(
    utf8_start: usize,
    utf8_end: usize,
    active_line_start: usize,
    active_line_end: usize,
    line_ranges: &[(usize, usize)],
) -> bool {
    let s_line = line_index_for_byte(utf8_start, line_ranges);
    let end_probe = utf8_end.saturating_sub(1).max(utf8_start);
    let e_line = line_index_for_byte(end_probe, line_ranges);
    s_line <= active_line_end && e_line >= active_line_start
}

fn push_tag_run(
    tags: &mut Vec<MarkdownTagRun>,
    source: &str,
    byte_to_char: &[usize],
    kind: MarkdownTagKind,
    start: usize,
    end: usize,
) {
    if tags.len() >= MAX_DECORATOR_TAGS {
        return;
    }
    if start < end
        && end <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(end)
    {
        tags.push(MarkdownTagRun {
            kind,
            utf8_start: start,
            utf8_end: end,
            char_start: byte_to_char[start],
            char_end: byte_to_char[end],
        });
    }
}

impl MarkdownDecoratorPlan {
    pub fn build(
        source: &str,
        selection_start_utf8: usize,
        selection_end_utf8: usize,
        active_preedit_utf8_range: Option<(usize, usize)>,
        theme: &ResolvedTheme,
    ) -> Self {
        if active_preedit_utf8_range.is_some() {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: true,
                skipped_due_to_size: false,
            };
        }
        if source.is_empty() {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: false,
            };
        }
        if source.len() > MAX_LIVE_PREVIEW_BYTES {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: true,
            };
        }

        let doc = MarkdownDocument::parse(source);
        Self::build_with_document_inner(
            source,
            &doc,
            Some((selection_start_utf8, selection_end_utf8)),
            None,
            theme,
        )
    }

    pub fn build_preview(source: &str, theme: &ResolvedTheme) -> Self {
        if source.is_empty() {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: false,
            };
        }
        if source.len() > MAX_LIVE_PREVIEW_BYTES {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: true,
            };
        }
        let doc = MarkdownDocument::parse(source);
        Self::build_with_document_inner(source, &doc, None, None, theme)
    }

    pub fn build_with_document(
        source: &str,
        doc: &MarkdownDocument,
        selection_start_utf8: usize,
        selection_end_utf8: usize,
        active_preedit_utf8_range: Option<(usize, usize)>,
        theme: &ResolvedTheme,
    ) -> Self {
        Self::build_with_document_inner(
            source,
            doc,
            Some((selection_start_utf8, selection_end_utf8)),
            active_preedit_utf8_range,
            theme,
        )
    }

    fn build_with_document_inner(
        source: &str,
        doc: &MarkdownDocument,
        selection_utf8: Option<(usize, usize)>,
        active_preedit_utf8_range: Option<(usize, usize)>,
        theme: &ResolvedTheme,
    ) -> Self {
        if active_preedit_utf8_range.is_some() {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: true,
                skipped_due_to_size: false,
            };
        }
        if source.is_empty() {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: false,
            };
        }
        if source.len() > MAX_LIVE_PREVIEW_BYTES {
            return Self {
                tags: Vec::new(),
                suspended_for_preedit: false,
                skipped_due_to_size: true,
            };
        }

        let byte_to_char = build_byte_to_char_table(source);
        let line_ranges = compute_line_ranges(source);
        let active_lines = selection_utf8.map(|(sel_start, sel_end)| {
            let sel_lo = sel_start.min(sel_end).min(source.len());
            let sel_hi = sel_start.max(sel_end).min(source.len());
            let active_line_start = line_index_for_byte(sel_lo, &line_ranges);
            let active_line_end = line_index_for_byte(
                if sel_hi > sel_lo { sel_hi - 1 } else { sel_lo },
                &line_ranges,
            );
            (active_line_start, active_line_end)
        });

        let mut tags = Vec::new();

        for span in doc.spans() {
            if tags.len() >= MAX_DECORATOR_TAGS {
                break;
            }
            let r = span.range.utf8;
            let content = span.content_range.map(|c| c.utf8).unwrap_or(r);
            let is_active = active_lines.is_some_and(|(active_line_start, active_line_end)| {
                span_overlaps_active_lines(
                    r.start,
                    r.end,
                    active_line_start,
                    active_line_end,
                    &line_ranges,
                )
            });

            match &span.kind {
                MarkdownSpanKind::Heading { level } => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Heading(*level),
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::Strong => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Bold,
                        content.start,
                        content.end,
                    );
                }
                MarkdownSpanKind::Emphasis => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Italic,
                        content.start,
                        content.end,
                    );
                }
                MarkdownSpanKind::StrongEmphasis => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Bold,
                        content.start,
                        content.end,
                    );
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Italic,
                        content.start,
                        content.end,
                    );
                }
                MarkdownSpanKind::Strikethrough => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Strikethrough,
                        content.start,
                        content.end,
                    );
                }
                MarkdownSpanKind::InlineCode => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::InlineCode,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::FencedCode { .. } | MarkdownSpanKind::CodeBody => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::CodeBlock,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::Link { .. }
                | MarkdownSpanKind::WikiLink { .. }
                | MarkdownSpanKind::Embed { .. }
                | MarkdownSpanKind::TypicaUri { .. }
                | MarkdownSpanKind::Autolink { .. } => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Link,
                        content.start,
                        content.end,
                    );
                }
                MarkdownSpanKind::Image { .. } => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Link,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::Blockquote => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Blockquote,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::Callout { .. } => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Callout,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::InlineMath | MarkdownSpanKind::BlockMath => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Math,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::ThematicBreak => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::ThematicBreak,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::Table { .. }
                | MarkdownSpanKind::TableRow { .. }
                | MarkdownSpanKind::TableCell { .. } => {
                    push_tag_run(
                        &mut tags,
                        source,
                        &byte_to_char,
                        MarkdownTagKind::Table,
                        r.start,
                        r.end,
                    );
                }
                MarkdownSpanKind::ListItem { .. } => {
                    for syn in &span.syntax_ranges {
                        push_tag_run(
                            &mut tags,
                            source,
                            &byte_to_char,
                            MarkdownTagKind::ListMarker,
                            syn.utf8.start,
                            syn.utf8.end,
                        );
                    }
                    continue;
                }
            }

            let syntax_kind = if is_active {
                MarkdownTagKind::SyntaxRevealed
            } else {
                MarkdownTagKind::SyntaxMuted
            };
            for syn in &span.syntax_ranges {
                push_tag_run(
                    &mut tags,
                    source,
                    &byte_to_char,
                    syntax_kind,
                    syn.utf8.start,
                    syn.utf8.end,
                );
            }
        }

        if theme.typography.cjk_latin_auto_spacing {
            for (b_start, b_end) in
                cjk_latin_boundary_byte_ranges(source, MAX_CJK_AUTO_SPACING_BOUNDARIES)
            {
                push_tag_run(
                    &mut tags,
                    source,
                    &byte_to_char,
                    MarkdownTagKind::CjkLatinSpacing,
                    b_start,
                    b_end,
                );
            }
        }

        Self {
            tags,
            suspended_for_preedit: false,
            skipped_due_to_size: false,
        }
    }
}

use gtk4::gdk;
use gtk4::pango;
use gtk4::prelude::*;
use typica_linux_core::{
    EditorFindReplaceState, EditorMatchRange, MarkdownDecoratorPlan, MarkdownTagKind,
    TextBufferEdit, TextBufferTransform, indent_text_lines, insert_markdown_link,
    outdent_text_lines, toggle_markdown_bold, toggle_markdown_code, toggle_markdown_italic,
};
use typica_theme::ResolvedTheme;

const MARKDOWN_TAG_NAMES: [&str; 20] = [
    "typica-h1",
    "typica-h2",
    "typica-h3",
    "typica-h4",
    "typica-h5",
    "typica-h6",
    "typica-bold",
    "typica-italic",
    "typica-strike",
    "typica-inline-code",
    "typica-code-block",
    "typica-link",
    "typica-blockquote",
    "typica-callout",
    "typica-math",
    "typica-thematic-break",
    "typica-table",
    "typica-list-marker",
    "typica-syntax-muted",
    "typica-syntax-revealed",
];

fn clear_markdown_tags(buffer: &gtk4::TextBuffer) {
    let table = buffer.tag_table();
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    for name in MARKDOWN_TAG_NAMES {
        if let Some(tag) = table.lookup(name) {
            buffer.remove_tag(&tag, &start, &end);
        }
    }
    if let Some(tag) = table.lookup("typica-cjk-latin-space") {
        buffer.remove_tag(&tag, &start, &end);
    }
}

pub fn apply_find_highlights(
    buffer: &gtk4::TextBuffer,
    find_replace: &EditorFindReplaceState,
    theme: &ResolvedTheme,
) {
    let table = buffer.tag_table();
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    if let Some(tag) = table.lookup("typica-find-match") {
        buffer.remove_tag(&tag, &start, &end);
    }
    if let Some(tag) = table.lookup("typica-find-active") {
        buffer.remove_tag(&tag, &start, &end);
    }
    if !find_replace.visible || find_replace.matches.is_empty() {
        return;
    }
    let match_tag = ensure_tag(&table, "typica-find-match");
    if let Some(rgba) = parse_rgba(&theme.colors.semantic.warning, Some(0.24)) {
        match_tag.set_background_rgba(Some(&rgba));
    }
    let active_tag = ensure_tag(&table, "typica-find-active");
    if let Some(rgba) = parse_rgba(&theme.colors.semantic.accent, Some(0.38)) {
        active_tag.set_background_rgba(Some(&rgba));
    }
    let total_chars = end.offset().max(0) as usize;
    for (idx, m) in find_replace.matches.iter().enumerate() {
        let c_start = m.char_start.min(total_chars) as i32;
        let c_end = m.char_end.min(total_chars) as i32;
        if c_start >= c_end {
            continue;
        }
        let s_iter = buffer.iter_at_offset(c_start);
        let e_iter = buffer.iter_at_offset(c_end);
        buffer.apply_tag(&match_tag, &s_iter, &e_iter);
        if find_replace.active_match_index == Some(idx) {
            buffer.apply_tag(&active_tag, &s_iter, &e_iter);
        }
    }
}

pub fn select_and_scroll_find_match(
    view: &gtk4::TextView,
    buffer: &gtk4::TextBuffer,
    range: EditorMatchRange,
) {
    let total_chars = buffer.end_iter().offset().max(0) as usize;
    let c_start = range.char_start.min(total_chars) as i32;
    let c_end = range.char_end.min(total_chars) as i32;
    let mut s_iter = buffer.iter_at_offset(c_start);
    let e_iter = buffer.iter_at_offset(c_end);
    buffer.select_range(&s_iter, &e_iter);
    view.scroll_to_iter(&mut s_iter, 0.15, false, 0.0, 0.5);
}

pub fn buffer_selection_char_range(buf: &gtk4::TextBuffer) -> (usize, usize) {
    if let Some((s, e)) = buf.selection_bounds() {
        let lo = s.offset().max(0) as usize;
        let hi = e.offset().max(0) as usize;
        (lo.min(hi), hi.saturating_sub(lo.min(hi)))
    } else {
        let insert_mark = buf.get_insert();
        let off = buf.iter_at_mark(&insert_mark).offset().max(0) as usize;
        (off, 0)
    }
}

pub fn apply_buffer_edits_undoable(
    buffer: &gtk4::TextBuffer,
    edits: &[TextBufferEdit],
    expected_final_content: &str,
) {
    let before = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), false)
        .to_string();
    if before == expected_final_content {
        return;
    }
    buffer.begin_user_action();
    if !edits.is_empty() {
        for edit in edits.iter().rev() {
            let total_chars = buffer.end_iter().offset().max(0) as usize;
            let c_start = edit.char_start.min(total_chars) as i32;
            let c_end = edit
                .char_end
                .min(total_chars)
                .max(edit.char_start.min(total_chars)) as i32;
            let mut s_iter = buffer.iter_at_offset(c_start);
            let mut e_iter = buffer.iter_at_offset(c_end);
            if c_start < c_end {
                buffer.delete(&mut s_iter, &mut e_iter);
            }
            if !edit.replacement.is_empty() {
                buffer.insert(&mut s_iter, &edit.replacement);
            }
        }
    }
    let after = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), false)
        .to_string();
    if after != expected_final_content {
        let mut s_iter = buffer.start_iter();
        let mut e_iter = buffer.end_iter();
        buffer.delete(&mut s_iter, &mut e_iter);
        if !expected_final_content.is_empty() {
            buffer.insert(&mut s_iter, expected_final_content);
        }
    }
    buffer.end_user_action();
}

pub fn apply_buffer_selection_chars(
    buffer: &gtk4::TextBuffer,
    cursor_char: usize,
    selection_len: usize,
) {
    let total_chars = buffer.end_iter().offset().max(0) as usize;
    let start_c = cursor_char.min(total_chars);
    let end_c = start_c.saturating_add(selection_len).min(total_chars);
    let s_iter = buffer.iter_at_offset(start_c as i32);
    if end_c > start_c {
        let e_iter = buffer.iter_at_offset(end_c as i32);
        buffer.select_range(&s_iter, &e_iter);
    } else {
        buffer.place_cursor(&s_iter);
    }
}

pub fn apply_buffer_transform_undoable(
    view: &gtk4::TextView,
    buffer: &gtk4::TextBuffer,
    edits: &[TextBufferEdit],
    expected_final_content: &str,
    cursor_char: usize,
    selection_len: usize,
) {
    apply_buffer_edits_undoable(buffer, edits, expected_final_content);
    apply_buffer_selection_chars(buffer, cursor_char, selection_len);
    let insert_mark = buffer.get_insert();
    view.scroll_mark_onscreen(&insert_mark);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorFormatAction {
    ToggleBold,
    ToggleItalic,
    ToggleCode,
    InsertLink,
    Indent,
    Outdent,
}

pub fn compute_editor_format_transform(
    action: EditorFormatAction,
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    link_text: Option<&str>,
    link_url: Option<&str>,
    spaces: usize,
    count: usize,
) -> TextBufferTransform {
    match action {
        EditorFormatAction::ToggleBold => toggle_markdown_bold(text, cursor_char, selection_len),
        EditorFormatAction::ToggleItalic => {
            toggle_markdown_italic(text, cursor_char, selection_len)
        }
        EditorFormatAction::ToggleCode => toggle_markdown_code(text, cursor_char, selection_len),
        EditorFormatAction::InsertLink => {
            insert_markdown_link(text, cursor_char, selection_len, link_text, link_url)
        }
        EditorFormatAction::Indent => {
            indent_text_lines(text, cursor_char, selection_len, spaces, count)
        }
        EditorFormatAction::Outdent => {
            outdent_text_lines(text, cursor_char, selection_len, spaces, count)
        }
    }
}

pub fn tag_name_for_kind(kind: MarkdownTagKind) -> &'static str {
    match kind {
        MarkdownTagKind::Heading(1) => "typica-h1",
        MarkdownTagKind::Heading(2) => "typica-h2",
        MarkdownTagKind::Heading(3) => "typica-h3",
        MarkdownTagKind::Heading(4) => "typica-h4",
        MarkdownTagKind::Heading(5) => "typica-h5",
        MarkdownTagKind::Heading(_) => "typica-h6",
        MarkdownTagKind::Bold => "typica-bold",
        MarkdownTagKind::Italic => "typica-italic",
        MarkdownTagKind::Strikethrough => "typica-strike",
        MarkdownTagKind::InlineCode => "typica-inline-code",
        MarkdownTagKind::CodeBlock => "typica-code-block",
        MarkdownTagKind::Link => "typica-link",
        MarkdownTagKind::Blockquote => "typica-blockquote",
        MarkdownTagKind::Callout => "typica-callout",
        MarkdownTagKind::Math => "typica-math",
        MarkdownTagKind::ThematicBreak => "typica-thematic-break",
        MarkdownTagKind::Table => "typica-table",
        MarkdownTagKind::ListMarker => "typica-list-marker",
        MarkdownTagKind::SyntaxMuted => "typica-syntax-muted",
        MarkdownTagKind::SyntaxRevealed => "typica-syntax-revealed",
        MarkdownTagKind::CjkLatinSpacing => "typica-cjk-latin-space",
    }
}

pub fn compute_readable_horizontal_margin(
    container_width_px: i32,
    max_line_width_chars: u32,
    font_size_pt: f64,
    min_margin_px: i32,
) -> i32 {
    if container_width_px <= 0 {
        return min_margin_px;
    }
    let approx_char_px = (font_size_pt * 0.62).max(6.0);
    let target_width_px =
        (max_line_width_chars.clamp(32, 240) as f64 * approx_char_px).ceil() as i32;
    if container_width_px <= target_width_px + min_margin_px * 2 {
        min_margin_px
    } else {
        ((container_width_px - target_width_px) / 2).max(min_margin_px)
    }
}

fn parse_rgba(hex: &str, alpha: Option<f32>) -> Option<gdk::RGBA> {
    let mut rgba = gdk::RGBA::parse(hex).ok()?;
    if let Some(a) = alpha {
        rgba.set_alpha(a);
    }
    Some(rgba)
}

fn ensure_tag(table: &gtk4::TextTagTable, name: &str) -> gtk4::TextTag {
    if let Some(existing) = table.lookup(name) {
        return existing;
    }
    let tag = gtk4::TextTag::new(Some(name));
    table.add(&tag);
    tag
}

pub struct MarkdownLiveDecorator {
    pending_redecorate: bool,
    preedit_active: bool,
    last_decorated_text: String,
    last_cursor_line: i32,
}

impl Default for MarkdownLiveDecorator {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownLiveDecorator {
    pub fn new() -> Self {
        Self {
            pending_redecorate: false,
            preedit_active: false,
            last_decorated_text: String::new(),
            last_cursor_line: -1,
        }
    }

    pub fn is_preedit_active(&self) -> bool {
        self.preedit_active
    }

    pub fn has_pending_redecorate(&self) -> bool {
        self.pending_redecorate
    }

    pub fn set_preedit_active(&mut self, active: bool) {
        self.preedit_active = active;
        if active {
            self.pending_redecorate = true;
        }
    }

    pub fn invalidate(&mut self) {
        self.last_decorated_text.clear();
        self.last_cursor_line = -1;
    }

    pub fn apply_typography_to_view(
        &self,
        view: &gtk4::TextView,
        theme: &ResolvedTheme,
        width_px: i32,
    ) {
        let t = &theme.typography;
        let base_pt = t.font_size.clamp(10.0, 32.0);
        let extra_line_px =
            ((t.line_height_multiple.clamp(1.0, 3.5) - 1.0) * base_pt).round() as i32;
        let para_px = t.paragraph_spacing.clamp(0.0, 64.0).round() as i32;
        view.set_pixels_inside_wrap(extra_line_px.max(0));
        view.set_pixels_above_lines((extra_line_px / 2).max(0));
        view.set_pixels_below_lines(para_px.max((extra_line_px / 2).max(0)));
        let margin =
            compute_readable_horizontal_margin(width_px, t.max_line_width_chars, base_pt, 16);
        view.set_left_margin(margin);
        view.set_right_margin(margin);
    }

    pub fn sync_tags_for_theme(&self, buffer: &gtk4::TextBuffer, theme: &ResolvedTheme) {
        let table = buffer.tag_table();
        let t = &theme.typography;
        let s = &theme.colors.semantic;
        let syn = &theme.colors.syntax;
        let base_pt = t.font_size.clamp(10.0, 32.0);
        let mono_family = t.mono_font.as_str();

        let heading_scales = [
            (1u8, 1.75),
            (2u8, 1.45),
            (3u8, 1.25),
            (4u8, 1.12),
            (5u8, 1.05),
            (6u8, 1.0),
        ];
        for (level, scale) in heading_scales {
            let tag = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Heading(level)));
            tag.set_size_points((base_pt * scale).round());
            tag.set_weight(700);
            if let Some(rgba) = parse_rgba(&syn.heading, None) {
                tag.set_foreground_rgba(Some(&rgba));
            }
        }

        let bold = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Bold));
        bold.set_weight(700);

        let italic = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Italic));
        italic.set_style(pango::Style::Italic);

        let strike = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Strikethrough));
        strike.set_strikethrough(true);
        if let Some(rgba) = parse_rgba(&s.fg_muted, None) {
            strike.set_foreground_rgba(Some(&rgba));
        }

        let inline_code = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::InlineCode));
        inline_code.set_family(Some(mono_family));
        inline_code.set_size_points((base_pt * 0.92).max(10.0));
        if let Some(rgba) = parse_rgba(&syn.code, None) {
            inline_code.set_foreground_rgba(Some(&rgba));
        }
        if let Some(rgba) = parse_rgba(&syn.code_bg, None) {
            inline_code.set_background_rgba(Some(&rgba));
        }

        let code_block = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::CodeBlock));
        code_block.set_family(Some(mono_family));
        code_block.set_size_points((base_pt * 0.92).max(10.0));
        if let Some(rgba) = parse_rgba(&syn.code, None) {
            code_block.set_foreground_rgba(Some(&rgba));
        }
        if let Some(rgba) = parse_rgba(&syn.code_bg, None) {
            code_block.set_background_rgba(Some(&rgba));
        }

        let link = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Link));
        link.set_underline(pango::Underline::Single);
        if let Some(rgba) = parse_rgba(&syn.link, None) {
            link.set_foreground_rgba(Some(&rgba));
        }

        let blockquote = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Blockquote));
        blockquote.set_left_margin(16);
        if let Some(rgba) = parse_rgba(&syn.blockquote, None) {
            blockquote.set_foreground_rgba(Some(&rgba));
        }

        let callout = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Callout));
        callout.set_left_margin(16);
        if let Some(rgba) = parse_rgba(&s.accent, None) {
            callout.set_foreground_rgba(Some(&rgba));
        }

        let math = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Math));
        math.set_family(Some(mono_family));
        if let Some(rgba) = parse_rgba(&syn.type_name, None) {
            math.set_foreground_rgba(Some(&rgba));
        }
        if let Some(rgba) = parse_rgba(&syn.code_bg, None) {
            math.set_background_rgba(Some(&rgba));
        }

        let hr = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::ThematicBreak));
        if let Some(rgba) = parse_rgba(&s.border, None) {
            hr.set_foreground_rgba(Some(&rgba));
        }

        let table_tag = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::Table));
        table_tag.set_family(Some(mono_family));

        let marker = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::ListMarker));
        marker.set_weight(700);
        if let Some(rgba) = parse_rgba(&s.accent, None) {
            marker.set_foreground_rgba(Some(&rgba));
        }

        let muted = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::SyntaxMuted));
        muted.set_scale(0.85);
        if let Some(rgba) = parse_rgba(&s.fg_muted, Some(0.32)) {
            muted.set_foreground_rgba(Some(&rgba));
        }

        let revealed = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::SyntaxRevealed));
        if let Some(rgba) = parse_rgba(&s.fg_secondary, None) {
            revealed.set_foreground_rgba(Some(&rgba));
        }

        let cjk_space = ensure_tag(&table, tag_name_for_kind(MarkdownTagKind::CjkLatinSpacing));
        let extra_pango = ((t.font_size * 0.16).max(1.5) * pango::SCALE as f64).round() as i32;
        cjk_space.set_letter_spacing(extra_pango);
    }

    pub fn decorate_if_safe(
        &mut self,
        buffer: &gtk4::TextBuffer,
        theme: &ResolvedTheme,
        force: bool,
    ) {
        if self.preedit_active {
            self.pending_redecorate = true;
            return;
        }
        self.pending_redecorate = false;

        let start = buffer.start_iter();
        let end = buffer.end_iter();
        let source = buffer.text(&start, &end, false).to_string();

        let insert_mark = buffer.get_insert();
        let cursor_iter = buffer.iter_at_mark(&insert_mark);
        let cursor_line = cursor_iter.line();

        if !force && source == self.last_decorated_text && cursor_line == self.last_cursor_line {
            return;
        }

        self.sync_tags_for_theme(buffer, theme);
        clear_markdown_tags(buffer);

        let (sel_start_char, sel_end_char) = if let Some((s, e)) = buffer.selection_bounds() {
            (s.offset().max(0) as usize, e.offset().max(0) as usize)
        } else {
            let off = cursor_iter.offset().max(0) as usize;
            (off, off)
        };

        let sel_start_utf8 = char_offset_to_utf8(&source, sel_start_char);
        let sel_end_utf8 = char_offset_to_utf8(&source, sel_end_char);
        let plan = MarkdownDecoratorPlan::build(&source, sel_start_utf8, sel_end_utf8, None, theme);

        let table = buffer.tag_table();
        for run in plan.tags {
            if let Some(tag) = table.lookup(tag_name_for_kind(run.kind)) {
                let s_iter = buffer.iter_at_offset(run.char_start as i32);
                let e_iter = buffer.iter_at_offset(run.char_end as i32);
                buffer.apply_tag(&tag, &s_iter, &e_iter);
            }
        }

        self.last_decorated_text = source;
        self.last_cursor_line = cursor_line;
    }

    pub fn clear_markdown_decoration(&mut self, buffer: &gtk4::TextBuffer) {
        clear_markdown_tags(buffer);
        self.invalidate();
    }

    pub fn decorate_preview(&self, buffer: &gtk4::TextBuffer, theme: &ResolvedTheme) {
        let start = buffer.start_iter();
        let end = buffer.end_iter();
        let source = buffer.text(&start, &end, false).to_string();
        self.sync_tags_for_theme(buffer, theme);
        clear_markdown_tags(buffer);
        let plan = MarkdownDecoratorPlan::build_preview(&source, theme);
        let table = buffer.tag_table();
        for run in plan.tags {
            if let Some(tag) = table.lookup(tag_name_for_kind(run.kind)) {
                let s_iter = buffer.iter_at_offset(run.char_start as i32);
                let e_iter = buffer.iter_at_offset(run.char_end as i32);
                buffer.apply_tag(&tag, &s_iter, &e_iter);
            }
        }
    }
}

pub fn char_offset_to_utf8(source: &str, char_offset: usize) -> usize {
    if char_offset == 0 {
        return 0;
    }
    source
        .char_indices()
        .nth(char_offset)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(source.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorator_suspends_during_active_preedit_and_resumes_after_commit() {
        let mut decorator = MarkdownLiveDecorator::new();
        assert!(!decorator.is_preedit_active());
        assert!(!decorator.has_pending_redecorate());

        decorator.set_preedit_active(true);
        assert!(decorator.is_preedit_active());
        assert!(decorator.has_pending_redecorate());

        decorator.set_preedit_active(false);
        assert!(!decorator.is_preedit_active());
        assert!(decorator.has_pending_redecorate());
    }

    #[test]
    fn tag_names_and_readable_measure_margins_map_cleanly() {
        assert_eq!(tag_name_for_kind(MarkdownTagKind::Heading(1)), "typica-h1");
        assert_eq!(tag_name_for_kind(MarkdownTagKind::Heading(6)), "typica-h6");
        assert_eq!(
            tag_name_for_kind(MarkdownTagKind::CjkLatinSpacing),
            "typica-cjk-latin-space"
        );
        assert_eq!(
            tag_name_for_kind(MarkdownTagKind::SyntaxMuted),
            "typica-syntax-muted"
        );

        let wide_margin = compute_readable_horizontal_margin(1400, 68, 16.0, 16);
        assert!(wide_margin > 100);
        let narrow_margin = compute_readable_horizontal_margin(400, 68, 16.0, 16);
        assert_eq!(narrow_margin, 16);

        assert_eq!(char_offset_to_utf8("你好GTK", 2), "你好".len());
    }

    #[test]
    fn format_and_indent_transforms_compute_undo_edits_and_selections() {
        let bold = compute_editor_format_transform(
            EditorFormatAction::ToggleBold,
            "hello world",
            6,
            5,
            None,
            None,
            2,
            1,
        );
        assert!(bold.changed);
        assert_eq!(bold.content, "hello **world**");
        assert_eq!(bold.cursor_offset, 8);
        assert_eq!(bold.selection_len, 5);

        let link = compute_editor_format_transform(
            EditorFormatAction::InsertLink,
            "see ",
            4,
            0,
            Some("Typica"),
            Some("https://typica.dev"),
            2,
            1,
        );
        assert_eq!(link.content, "see [Typica](https://typica.dev)");
        assert_eq!(link.selection_len, 0);

        let indented = compute_editor_format_transform(
            EditorFormatAction::Indent,
            "one\ntwo",
            0,
            7,
            None,
            None,
            2,
            1,
        );
        assert_eq!(indented.content, "  one\n  two");
        let outdented = compute_editor_format_transform(
            EditorFormatAction::Outdent,
            &indented.content,
            indented.cursor_offset,
            indented.selection_len,
            None,
            None,
            2,
            1,
        );
        assert_eq!(outdented.content, "one\ntwo");
    }
}

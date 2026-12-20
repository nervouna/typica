use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::workspace::ItemViewDetail;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    Compact,
    Medium,
    Regular,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitVisibility {
    All,
    DoubleColumn,
    DetailOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftConflict {
    pub item_id: String,
    pub base_revision: Option<u64>,
    pub incoming_revision: u64,
    pub incoming_title: String,
    pub incoming_content: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftResolution {
    Cleared,
    SwitchedItem,
    RedactedLocked,
    HydratedUnlocked,
    UpdatedClean,
    NoChange,
    ConflictPreserved,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftState {
    pub selected_item_id: Option<String>,
    pub title_draft: String,
    pub content_draft: String,
    pub clean_title: String,
    pub clean_content: String,
    pub base_revision: Option<u64>,
    pub is_encrypted: bool,
    pub locked: bool,
    pub conflict: Option<DraftConflict>,
}

impl DraftState {
    pub fn is_dirty(&self) -> bool {
        if self.selected_item_id.is_none() || self.locked {
            return false;
        }
        self.title_draft != self.clean_title || self.content_draft != self.clean_content
    }

    pub fn select_none(&mut self) {
        self.selected_item_id = None;
        self.title_draft.zeroize();
        self.content_draft.zeroize();
        self.clean_title.zeroize();
        self.clean_content.zeroize();
        self.base_revision = None;
        self.is_encrypted = false;
        self.locked = false;
        self.conflict = None;
    }

    pub fn apply_detail(&mut self, detail: Option<&ItemViewDetail>) {
        let Some(detail) = detail else {
            self.select_none();
            return;
        };
        self.selected_item_id = Some(detail.item.id.clone());
        self.conflict = None;
        self.is_encrypted = detail.decryption_locked
            || detail.item.encryption_mode == typica_model::EncryptionMode::E2eeV1;
        if detail.decryption_locked {
            self.title_draft.zeroize();
            self.content_draft.zeroize();
            self.clean_title.zeroize();
            self.clean_content.zeroize();
            self.base_revision = Some(detail.item.revision);
            self.locked = true;
        } else {
            let content = detail.item.content_inline.clone().unwrap_or_default();
            self.title_draft = detail.item.title.clone();
            self.content_draft = content.clone();
            self.clean_title = detail.item.title.clone();
            self.clean_content = content;
            self.base_revision = Some(detail.item.revision);
            self.locked = false;
        }
    }

    pub fn redact_locked(&mut self, base_revision: Option<u64>) {
        self.title_draft.zeroize();
        self.content_draft.zeroize();
        self.clean_title.zeroize();
        self.clean_content.zeroize();
        self.is_encrypted = true;
        self.locked = true;
        self.conflict = None;
        if let Some(rev) = base_revision {
            self.base_revision = Some(rev);
        }
    }

    pub fn reconcile(&mut self, detail: Option<&ItemViewDetail>) -> DraftResolution {
        let Some(detail) = detail else {
            if self.selected_item_id.is_some() && (!self.is_dirty() || self.locked) {
                self.select_none();
                return DraftResolution::Cleared;
            }
            return DraftResolution::NoChange;
        };

        if self.selected_item_id.as_deref() != Some(detail.item.id.as_str()) {
            self.apply_detail(Some(detail));
            return DraftResolution::SwitchedItem;
        }

        self.is_encrypted = detail.decryption_locked
            || detail.item.encryption_mode == typica_model::EncryptionMode::E2eeV1;

        if detail.decryption_locked {
            self.redact_locked(Some(detail.item.revision));
            return DraftResolution::RedactedLocked;
        }

        let next_title = detail.item.title.clone();
        let next_content = detail.item.content_inline.clone().unwrap_or_default();

        if self.locked {
            self.title_draft = next_title.clone();
            self.content_draft = next_content.clone();
            self.clean_title = next_title;
            self.clean_content = next_content;
            self.base_revision = Some(detail.item.revision);
            self.locked = false;
            self.conflict = None;
            return DraftResolution::HydratedUnlocked;
        }

        if !self.is_dirty() {
            if self.title_draft != next_title
                || self.content_draft != next_content
                || self.clean_title != next_title
                || self.clean_content != next_content
                || self.base_revision != Some(detail.item.revision)
            {
                self.title_draft = next_title.clone();
                self.content_draft = next_content.clone();
                self.clean_title = next_title;
                self.clean_content = next_content;
                self.base_revision = Some(detail.item.revision);
                self.conflict = None;
                return DraftResolution::UpdatedClean;
            }
            return DraftResolution::NoChange;
        }

        if self.base_revision != Some(detail.item.revision) {
            self.conflict = Some(DraftConflict {
                item_id: detail.item.id.clone(),
                base_revision: self.base_revision,
                incoming_revision: detail.item.revision,
                incoming_title: detail.item.title.clone(),
                incoming_content: detail.item.content_inline.clone(),
            });
            return DraftResolution::ConflictPreserved;
        }

        DraftResolution::NoChange
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorPresentationMode {
    #[default]
    LivePreview,
    Source,
    Split,
}

impl EditorPresentationMode {
    pub fn display_title(self) -> &'static str {
        match self {
            Self::LivePreview => "Live",
            Self::Source => "Source",
            Self::Split => "Split",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorMatchRange {
    pub utf8_start: usize,
    pub utf8_end: usize,
    pub char_start: usize,
    pub char_end: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitOrientation {
    #[default]
    None,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusPane {
    Sidebar,
    List,
    #[default]
    Editor,
    Inspector,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBufferEdit {
    pub char_start: usize,
    pub char_end: usize,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBufferTransform {
    pub content: String,
    pub cursor_offset: usize,
    pub selection_len: usize,
    pub edits: Vec<TextBufferEdit>,
    pub changed: bool,
}

const MAX_NAV_HISTORY: usize = 100;

fn char_to_byte_offsets(text: &str) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(text.chars().count() + 1);
    for (byte_idx, _) in text.char_indices() {
        offsets.push(byte_idx);
    }
    offsets.push(text.len());
    offsets
}

fn leading_char_run(s: &str, ch: char) -> usize {
    s.chars().take_while(|&c| c == ch).count()
}

fn trailing_char_run(s: &str, ch: char) -> usize {
    s.chars().rev().take_while(|&c| c == ch).count()
}

fn inner_has_delim_pair(inner: &str, prefix: &str, suffix: &str) -> bool {
    if !inner.starts_with(prefix) || !inner.ends_with(suffix) {
        return false;
    }
    if inner.len() < prefix.len() + suffix.len() {
        return false;
    }
    match prefix {
        "*" => leading_char_run(inner, '*') % 2 == 1 && trailing_char_run(inner, '*') % 2 == 1,
        "**" => leading_char_run(inner, '*') >= 2 && trailing_char_run(inner, '*') >= 2,
        "`" => leading_char_run(inner, '`') == 1 && trailing_char_run(inner, '`') == 1,
        _ => true,
    }
}

fn surrounding_has_delim_pair(before: &str, after: &str, prefix: &str, suffix: &str) -> bool {
    if !before.ends_with(prefix) || !after.starts_with(suffix) {
        return false;
    }
    match prefix {
        "*" => trailing_char_run(before, '*') % 2 == 1 && leading_char_run(after, '*') % 2 == 1,
        "**" => trailing_char_run(before, '*') >= 2 && leading_char_run(after, '*') >= 2,
        "`" => trailing_char_run(before, '`') == 1 && leading_char_run(after, '`') == 1,
        _ => true,
    }
}

pub fn toggle_markdown_inline_format(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    prefix: &str,
    suffix: &str,
) -> TextBufferTransform {
    let offsets = char_to_byte_offsets(text);
    let total_chars = offsets.len() - 1;
    let sel_start = cursor_char.min(total_chars);
    let sel_end = sel_start.saturating_add(selection_len).min(total_chars);
    let start_b = offsets[sel_start];
    let end_b = offsets[sel_end];
    let inner = &text[start_b..end_b];
    let prefix_chars = prefix.chars().count();
    let suffix_chars = suffix.chars().count();

    if inner_has_delim_pair(inner, prefix, suffix) {
        let unwrapped = &inner[prefix.len()..inner.len() - suffix.len()];
        let unwrapped_chars = unwrapped.chars().count();
        let mut updated = String::with_capacity(text.len() - prefix.len() - suffix.len());
        updated.push_str(&text[..start_b]);
        updated.push_str(unwrapped);
        updated.push_str(&text[end_b..]);
        return TextBufferTransform {
            content: updated,
            cursor_offset: sel_start,
            selection_len: unwrapped_chars,
            edits: vec![TextBufferEdit {
                char_start: sel_start,
                char_end: sel_end,
                replacement: unwrapped.to_string(),
            }],
            changed: true,
        };
    }

    let before = &text[..start_b];
    let after = &text[end_b..];
    if sel_start >= prefix_chars
        && sel_end + suffix_chars <= total_chars
        && surrounding_has_delim_pair(before, after, prefix, suffix)
    {
        let outer_start_c = sel_start - prefix_chars;
        let outer_end_c = sel_end + suffix_chars;
        let outer_start_b = offsets[outer_start_c];
        let outer_end_b = offsets[outer_end_c];
        let mut updated = String::with_capacity(text.len() - prefix.len() - suffix.len());
        updated.push_str(&text[..outer_start_b]);
        updated.push_str(inner);
        updated.push_str(&text[outer_end_b..]);
        return TextBufferTransform {
            content: updated,
            cursor_offset: outer_start_c,
            selection_len: sel_end - sel_start,
            edits: vec![TextBufferEdit {
                char_start: outer_start_c,
                char_end: outer_end_c,
                replacement: inner.to_string(),
            }],
            changed: true,
        };
    }

    let wrapped = format!("{prefix}{inner}{suffix}");
    let mut updated = String::with_capacity(text.len() + prefix.len() + suffix.len());
    updated.push_str(&text[..start_b]);
    updated.push_str(&wrapped);
    updated.push_str(&text[end_b..]);
    TextBufferTransform {
        content: updated,
        cursor_offset: sel_start + prefix_chars,
        selection_len: sel_end - sel_start,
        edits: vec![TextBufferEdit {
            char_start: sel_start,
            char_end: sel_end,
            replacement: wrapped,
        }],
        changed: true,
    }
}

pub fn toggle_markdown_bold(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
) -> TextBufferTransform {
    toggle_markdown_inline_format(text, cursor_char, selection_len, "**", "**")
}

pub fn toggle_markdown_italic(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
) -> TextBufferTransform {
    toggle_markdown_inline_format(text, cursor_char, selection_len, "*", "*")
}

pub fn toggle_markdown_code(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
) -> TextBufferTransform {
    toggle_markdown_inline_format(text, cursor_char, selection_len, "`", "`")
}

pub fn insert_markdown_link(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    link_text: Option<&str>,
    link_url: Option<&str>,
) -> TextBufferTransform {
    let offsets = char_to_byte_offsets(text);
    let total_chars = offsets.len() - 1;
    let sel_start = cursor_char.min(total_chars);
    let sel_end = sel_start.saturating_add(selection_len).min(total_chars);
    let start_b = offsets[sel_start];
    let end_b = offsets[sel_end];
    let inner = &text[start_b..end_b];

    let (replacement, new_cursor, new_sel_len) = match (link_text, link_url) {
        (Some(t), Some(u)) => {
            let rep = format!("[{t}]({u})");
            let cursor = sel_start + rep.chars().count();
            (rep, cursor, 0)
        }
        (Some(t), None) => {
            let rep = format!("[{t}](url)");
            let url_start = sel_start + 1 + t.chars().count() + 2;
            (rep, url_start, 3)
        }
        (None, Some(u)) => {
            let rep = format!("[{inner}]({u})");
            let cursor = if inner.is_empty() {
                sel_start + 1
            } else {
                sel_start + rep.chars().count()
            };
            (rep, cursor, 0)
        }
        (None, None) => {
            if inner.is_empty() {
                ("[](url)".to_string(), sel_start + 1, 0)
            } else {
                let rep = format!("[{inner}](url)");
                let url_start = sel_start + 1 + inner.chars().count() + 2;
                (rep, url_start, 3)
            }
        }
    };

    let mut updated = String::with_capacity(text.len() + replacement.len());
    updated.push_str(&text[..start_b]);
    updated.push_str(&replacement);
    updated.push_str(&text[end_b..]);

    TextBufferTransform {
        content: updated,
        cursor_offset: new_cursor,
        selection_len: new_sel_len,
        edits: vec![TextBufferEdit {
            char_start: sel_start,
            char_end: sel_end,
            replacement,
        }],
        changed: true,
    }
}

pub fn indent_text_lines(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    spaces: usize,
    count: usize,
) -> TextBufferTransform {
    transform_line_indentation(text, cursor_char, selection_len, true, spaces, count)
}

pub fn outdent_text_lines(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    spaces: usize,
    count: usize,
) -> TextBufferTransform {
    transform_line_indentation(text, cursor_char, selection_len, false, spaces, count)
}

fn transform_line_indentation(
    text: &str,
    cursor_char: usize,
    selection_len: usize,
    indent: bool,
    spaces: usize,
    count: usize,
) -> TextBufferTransform {
    let offsets = char_to_byte_offsets(text);
    let total_chars = offsets.len() - 1;
    let sel_start = cursor_char.min(total_chars);
    let sel_end = sel_start.saturating_add(selection_len).min(total_chars);

    let chars: Vec<char> = text.chars().collect();
    let mut block_char_start = sel_start;
    while block_char_start > 0 && chars[block_char_start - 1] != '\n' {
        block_char_start -= 1;
    }
    let last_probe = if sel_end > sel_start {
        sel_end - 1
    } else {
        sel_start
    };
    let mut block_char_end = last_probe;
    while block_char_end < total_chars && chars[block_char_end] != '\n' {
        block_char_end += 1;
    }

    let block_start_b = offsets[block_char_start];
    let block_end_b = offsets[block_char_end];
    let block = &text[block_start_b..block_end_b];

    let spaces_per_step = spaces.clamp(1, 8);
    let steps = count.max(1);
    let pad = " ".repeat(spaces_per_step * steps);
    let pad_chars = spaces_per_step * steps;

    let lines: Vec<&str> = block.split('\n').collect();
    let is_single_line = lines.len() == 1;
    let mut transformed_lines = Vec::with_capacity(lines.len());
    let mut first_delta: isize = 0;
    let mut total_delta: isize = 0;

    for (idx, line) in lines.iter().enumerate() {
        let (next_line, delta): (String, isize) = if indent {
            if !is_single_line && line.is_empty() {
                (String::new(), 0)
            } else {
                (format!("{pad}{line}"), pad_chars as isize)
            }
        } else {
            let mut rest = *line;
            let mut removed = 0usize;
            for _ in 0..steps {
                if let Some(stripped) = rest.strip_prefix('\t') {
                    rest = stripped;
                    removed += 1;
                } else {
                    let leading_spaces = rest
                        .chars()
                        .take(spaces_per_step)
                        .take_while(|&c| c == ' ')
                        .count();
                    if leading_spaces == 0 {
                        break;
                    }
                    rest = &rest[leading_spaces..];
                    removed += leading_spaces;
                }
            }
            (rest.to_string(), -(removed as isize))
        };
        if idx == 0 {
            first_delta = delta;
        }
        total_delta += delta;
        transformed_lines.push(next_line);
    }

    let new_block = transformed_lines.join("\n");
    if new_block == block {
        return TextBufferTransform {
            content: text.to_string(),
            cursor_offset: sel_start,
            selection_len: sel_end - sel_start,
            edits: Vec::new(),
            changed: false,
        };
    }

    let (new_cursor, new_sel_len) = if sel_end == sel_start {
        let next_c = ((sel_start as isize) + first_delta).max(block_char_start as isize) as usize;
        (next_c, 0)
    } else {
        let next_start = if sel_start == block_char_start {
            block_char_start
        } else {
            ((sel_start as isize) + first_delta).max(block_char_start as isize) as usize
        };
        let next_end = ((sel_end as isize) + total_delta).max(next_start as isize) as usize;
        (next_start, next_end.saturating_sub(next_start))
    };

    let mut updated = String::with_capacity(text.len() + new_block.len());
    updated.push_str(&text[..block_start_b]);
    updated.push_str(&new_block);
    updated.push_str(&text[block_end_b..]);

    TextBufferTransform {
        content: updated,
        cursor_offset: new_cursor,
        selection_len: new_sel_len,
        edits: vec![TextBufferEdit {
            char_start: block_char_start,
            char_end: block_char_end,
            replacement: new_block,
        }],
        changed: true,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VimSearchDirection {
    #[default]
    Forward,
    Backward,
}

impl VimSearchDirection {
    pub fn inverted(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorFindReplaceState {
    pub visible: bool,
    pub replace_visible: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub vim_search_direction: VimSearchDirection,
    pub initial_direction: VimSearchDirection,
    pub matches: Vec<EditorMatchRange>,
    pub active_match_index: Option<usize>,
    pub active_match_range: Option<EditorMatchRange>,
    pub reveal_token: u64,
}

impl EditorFindReplaceState {
    pub fn clear(&mut self, close_bar: bool, clear_queries: bool) {
        if close_bar {
            self.visible = false;
            self.replace_visible = false;
            self.initial_direction = VimSearchDirection::Forward;
        }
        if clear_queries {
            self.query.zeroize();
            self.replacement.zeroize();
            self.vim_search_direction = VimSearchDirection::Forward;
            self.initial_direction = VimSearchDirection::Forward;
        }
        self.matches.clear();
        self.active_match_index = None;
        self.active_match_range = None;
    }

    pub fn badge_text(&self) -> String {
        if self.query.is_empty() {
            return "0".to_string();
        }
        if let Some(active) = self.active_match_index {
            format!("{}/{}", active + 1, self.matches.len())
        } else {
            format!("0/{}", self.matches.len())
        }
    }
}

pub fn compute_editor_find_matches(
    text: &str,
    query: &str,
    case_sensitive: bool,
) -> Vec<EditorMatchRange> {
    if query.is_empty() || text.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        let query_chars = query.chars().count();
        let mut byte_to_char = vec![0usize; text.len() + 1];
        let mut c_idx = 0usize;
        for (b_idx, ch) in text.char_indices() {
            for slot in &mut byte_to_char[b_idx..b_idx + ch.len_utf8()] {
                *slot = c_idx;
            }
            c_idx += 1;
        }
        byte_to_char[text.len()] = c_idx;

        return text
            .match_indices(query)
            .map(|(utf8_start, matched)| {
                let utf8_end = utf8_start + matched.len();
                let char_start = byte_to_char[utf8_start];
                EditorMatchRange {
                    utf8_start,
                    utf8_end,
                    char_start,
                    char_end: char_start + query_chars,
                }
            })
            .collect();
    }

    let q_folded: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if q_folded.is_empty() {
        return Vec::new();
    }
    let chars_with_offsets: Vec<(usize, char)> = text.char_indices().collect();
    let mut matches = Vec::new();
    let mut i = 0usize;
    while i < chars_with_offsets.len() {
        let (start_byte, _) = chars_with_offsets[i];
        let mut qi = 0usize;
        let mut j = i;
        let mut matched = false;
        while j < chars_with_offsets.len() {
            let (_, ch) = chars_with_offsets[j];
            let mut fits = true;
            for folded in ch.to_lowercase() {
                if qi < q_folded.len() && q_folded[qi] == folded {
                    qi += 1;
                } else {
                    fits = false;
                    break;
                }
            }
            if !fits {
                break;
            }
            j += 1;
            if qi == q_folded.len() {
                matched = true;
                break;
            }
        }
        if matched && j > i {
            let end_byte = if j < chars_with_offsets.len() {
                chars_with_offsets[j].0
            } else {
                text.len()
            };
            matches.push(EditorMatchRange {
                utf8_start: start_byte,
                utf8_end: end_byte,
                char_start: i,
                char_end: j,
            });
            i = j;
        } else {
            i += 1;
        }
    }
    matches
}

#[derive(Debug, Clone)]
pub struct AdaptiveLayoutState {
    pub mode: LayoutMode,
    pub split_visibility: SplitVisibility,
    pub selected_folder_id: Option<String>,
    pub is_sidebar_visible: bool,
    pub is_inspector_open: bool,
    pub is_command_palette_open: bool,
    pub is_share_sheet_open: bool,
    pub is_export_sheet_open: bool,
    pub is_graph_open: bool,
    pub command_palette_query: String,
    pub is_search_focused: bool,
    pub focused_pane: FocusPane,
    pub editor_scroll_offset: f64,
    pub editor_cursor_offset: usize,
    pub editor_selection_len: usize,
    pub is_editor_focused: bool,
    pub editor_presentation_mode: EditorPresentationMode,
    pub find_replace: EditorFindReplaceState,
    pub draft: DraftState,
    pub split_orientation: SplitOrientation,
    pub active_split_pane: usize,
    pub primary_item_id: Option<String>,
    pub secondary_item_id: Option<String>,
    open_tabs: Vec<String>,
    nav_back_stack: Vec<String>,
    nav_forward_stack: Vec<String>,
    user_hid_sidebar: bool,
    last_non_split_editor_mode: EditorPresentationMode,
    last_replace_edits: Vec<TextBufferEdit>,
    last_transform_edits: Vec<TextBufferEdit>,
}

impl Default for AdaptiveLayoutState {
    fn default() -> Self {
        Self::new(1200.0)
    }
}

impl AdaptiveLayoutState {
    pub fn new(initial_width: f64) -> Self {
        let mode = Self::resolve_mode(initial_width);
        let split_visibility = Self::default_visibility(mode);
        Self {
            mode,
            split_visibility,
            selected_folder_id: None,
            is_sidebar_visible: split_visibility != SplitVisibility::DetailOnly,
            is_inspector_open: false,
            is_command_palette_open: false,
            is_share_sheet_open: false,
            is_export_sheet_open: false,
            is_graph_open: false,
            command_palette_query: String::new(),
            is_search_focused: false,
            focused_pane: FocusPane::Editor,
            editor_scroll_offset: 0.0,
            editor_cursor_offset: 0,
            editor_selection_len: 0,
            is_editor_focused: false,
            editor_presentation_mode: EditorPresentationMode::LivePreview,
            find_replace: EditorFindReplaceState::default(),
            draft: DraftState::default(),
            split_orientation: SplitOrientation::None,
            active_split_pane: 0,
            primary_item_id: None,
            secondary_item_id: None,
            open_tabs: Vec::new(),
            nav_back_stack: Vec::new(),
            nav_forward_stack: Vec::new(),
            user_hid_sidebar: false,
            last_non_split_editor_mode: EditorPresentationMode::LivePreview,
            last_replace_edits: Vec::new(),
            last_transform_edits: Vec::new(),
        }
    }

    pub fn update_window_width(&mut self, width: f64) {
        let next = Self::resolve_mode(width);
        if next == self.mode {
            return;
        }
        self.mode = next;
        if !self.user_hid_sidebar {
            self.split_visibility = Self::default_visibility(next);
            self.is_sidebar_visible = self.split_visibility != SplitVisibility::DetailOnly;
        }
    }

    pub fn toggle_sidebar(&mut self) {
        if self.split_visibility == SplitVisibility::DetailOnly {
            self.user_hid_sidebar = false;
            self.split_visibility = Self::default_visibility(self.mode);
            self.is_sidebar_visible = true;
        } else {
            self.user_hid_sidebar = true;
            self.split_visibility = SplitVisibility::DetailOnly;
            self.is_sidebar_visible = false;
            if self.focused_pane == FocusPane::Sidebar {
                self.focused_pane = FocusPane::Editor;
            }
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.is_inspector_open = !self.is_inspector_open;
        if !self.is_inspector_open && self.focused_pane == FocusPane::Inspector {
            self.focused_pane = FocusPane::Editor;
        }
    }

    pub fn focus_pane(&mut self, pane: FocusPane) {
        self.is_search_focused = false;
        match pane {
            FocusPane::Sidebar => {
                if self.split_visibility == SplitVisibility::DetailOnly || !self.is_sidebar_visible
                {
                    self.user_hid_sidebar = false;
                    self.split_visibility = Self::default_visibility(self.mode);
                    self.is_sidebar_visible = true;
                }
            }
            FocusPane::Inspector => {
                self.is_inspector_open = true;
            }
            FocusPane::List | FocusPane::Editor => {}
        }
        self.focused_pane = pane;
    }

    pub fn can_go_back(&self) -> bool {
        !self.nav_back_stack.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.nav_forward_stack.is_empty()
    }

    pub fn open_tabs(&self) -> &[String] {
        &self.open_tabs
    }

    pub fn ensure_tab_open(&mut self, item_id: &str) {
        if !self.open_tabs.iter().any(|id| id == item_id) {
            self.open_tabs.push(item_id.to_string());
        }
    }

    pub fn record_navigation_visit(&mut self, from_item_id: Option<&str>, to_item_id: &str) {
        self.ensure_tab_open(to_item_id);
        if let Some(prev) = from_item_id
            && prev != to_item_id
            && self.nav_back_stack.last().map(String::as_str) != Some(prev)
        {
            self.nav_back_stack.push(prev.to_string());
            if self.nav_back_stack.len() > MAX_NAV_HISTORY {
                self.nav_back_stack.remove(0);
            }
        }
        self.nav_forward_stack.clear();
    }

    pub fn nav_back_candidates(&self) -> &[String] {
        &self.nav_back_stack
    }

    pub fn nav_forward_candidates(&self) -> &[String] {
        &self.nav_forward_stack
    }

    pub fn clear_nav_back(&mut self) {
        self.nav_back_stack.clear();
    }

    pub fn clear_nav_forward(&mut self) {
        self.nav_forward_stack.clear();
    }

    pub fn commit_nav_back_to(&mut self, idx: usize, push_forward: Option<&str>) {
        self.nav_back_stack.truncate(idx);
        if let Some(prev) = push_forward
            && self.nav_forward_stack.last().map(String::as_str) != Some(prev)
        {
            self.nav_forward_stack.push(prev.to_string());
            if self.nav_forward_stack.len() > MAX_NAV_HISTORY {
                self.nav_forward_stack.remove(0);
            }
        }
    }

    pub fn commit_nav_forward_to(&mut self, idx: usize, push_back: Option<&str>) {
        self.nav_forward_stack.truncate(idx);
        if let Some(prev) = push_back
            && self.nav_back_stack.last().map(String::as_str) != Some(prev)
        {
            self.nav_back_stack.push(prev.to_string());
            if self.nav_back_stack.len() > MAX_NAV_HISTORY {
                self.nav_back_stack.remove(0);
            }
        }
    }

    pub fn next_tab_after_close(&self, item_id: &str) -> Option<String> {
        let pos = self.open_tabs.iter().position(|id| id == item_id)?;
        self.open_tabs.get(pos + 1).cloned().or_else(|| {
            pos.checked_sub(1)
                .and_then(|i| self.open_tabs.get(i).cloned())
        })
    }

    pub fn remove_tab(&mut self, item_id: &str) -> bool {
        let before = self.open_tabs.len();
        self.open_tabs.retain(|id| id != item_id);
        self.open_tabs.len() != before
    }

    pub fn remove_item_from_navigation(&mut self, item_id: &str) {
        self.open_tabs.retain(|id| id != item_id);
        self.nav_back_stack.retain(|id| id != item_id);
        self.nav_back_stack.dedup();
        self.nav_forward_stack.retain(|id| id != item_id);
        self.nav_forward_stack.dedup();
    }

    pub fn is_split_open(&self) -> bool {
        self.split_orientation != SplitOrientation::None
    }

    pub fn inactive_split_item_id(&self) -> Option<&str> {
        if self.split_orientation == SplitOrientation::None {
            None
        } else if self.active_split_pane == 0 {
            self.secondary_item_id.as_deref()
        } else {
            self.primary_item_id.as_deref()
        }
    }

    pub fn sync_active_split_item(&mut self) {
        if self.split_orientation == SplitOrientation::None {
            self.active_split_pane = 0;
            self.primary_item_id = self.draft.selected_item_id.clone();
            self.secondary_item_id = None;
        } else if self.active_split_pane == 0 {
            self.primary_item_id = self.draft.selected_item_id.clone();
        } else {
            self.secondary_item_id = self.draft.selected_item_id.clone();
        }
    }

    pub fn open_split(&mut self, orientation: SplitOrientation) {
        if orientation == SplitOrientation::None {
            let _ = self.close_other_split_panes();
            return;
        }
        if self.split_orientation == SplitOrientation::None {
            self.split_orientation = orientation;
            self.active_split_pane = 0;
            self.primary_item_id = self.draft.selected_item_id.clone();
            self.secondary_item_id = self.draft.selected_item_id.clone();
        } else {
            self.split_orientation = orientation;
            self.sync_active_split_item();
        }
    }

    pub fn close_other_split_panes(&mut self) -> bool {
        let was_open = self.split_orientation != SplitOrientation::None;
        self.split_orientation = SplitOrientation::None;
        self.active_split_pane = 0;
        self.primary_item_id = self.draft.selected_item_id.clone();
        self.secondary_item_id = None;
        was_open
    }

    pub fn remove_item_from_split(&mut self, item_id: &str) {
        if self.split_orientation == SplitOrientation::None {
            if self.primary_item_id.as_deref() == Some(item_id) {
                self.primary_item_id = None;
            }
            return;
        }
        let primary_hit = self.primary_item_id.as_deref() == Some(item_id);
        let secondary_hit = self.secondary_item_id.as_deref() == Some(item_id);
        if primary_hit || secondary_hit {
            if self.draft.selected_item_id.as_deref() == Some(item_id) {
                self.draft.select_none();
            }
            self.split_orientation = SplitOrientation::None;
            self.active_split_pane = 0;
            self.primary_item_id = self.draft.selected_item_id.clone();
            self.secondary_item_id = None;
        }
    }

    pub fn open_command_palette(&mut self) {
        self.command_palette_query.clear();
        self.is_command_palette_open = true;
    }

    pub fn close_command_palette(&mut self) {
        self.is_command_palette_open = false;
    }

    pub fn open_share_sheet(&mut self) {
        self.close_command_palette();
        self.is_share_sheet_open = true;
    }

    pub fn close_share_sheet(&mut self) {
        self.is_share_sheet_open = false;
    }

    pub fn open_export_sheet(&mut self) {
        self.close_command_palette();
        self.is_export_sheet_open = true;
    }

    pub fn close_export_sheet(&mut self) {
        self.is_export_sheet_open = false;
    }

    pub fn open_graph_dialog(&mut self) {
        self.close_command_palette();
        self.is_graph_open = true;
    }

    pub fn close_graph_dialog(&mut self) {
        self.is_graph_open = false;
    }

    pub fn close_transient_overlays(&mut self) {
        self.close_command_palette();
        self.close_share_sheet();
        self.close_export_sheet();
        self.close_graph_dialog();
    }

    pub fn ensure_list_visible(&mut self) {
        if self.split_visibility == SplitVisibility::DetailOnly || !self.is_sidebar_visible {
            self.user_hid_sidebar = false;
            self.split_visibility = Self::default_visibility(self.mode);
            self.is_sidebar_visible = true;
        }
        self.focused_pane = FocusPane::List;
    }

    pub fn reset_cursor_tracking(&mut self) {
        self.editor_scroll_offset = 0.0;
        self.editor_cursor_offset = 0;
        self.editor_selection_len = 0;
    }

    pub fn set_editor_presentation_mode(&mut self, mode: EditorPresentationMode) {
        self.editor_presentation_mode = mode;
        if mode != EditorPresentationMode::Split {
            self.last_non_split_editor_mode = mode;
        }
    }

    pub fn toggle_editor_preview(&mut self) {
        match self.editor_presentation_mode {
            EditorPresentationMode::LivePreview => {
                self.editor_presentation_mode = EditorPresentationMode::Source;
                self.last_non_split_editor_mode = EditorPresentationMode::Source;
            }
            EditorPresentationMode::Source | EditorPresentationMode::Split => {
                self.editor_presentation_mode = EditorPresentationMode::LivePreview;
                self.last_non_split_editor_mode = EditorPresentationMode::LivePreview;
            }
        }
    }

    pub fn toggle_editor_split(&mut self) {
        if self.editor_presentation_mode == EditorPresentationMode::Split {
            self.editor_presentation_mode = self.last_non_split_editor_mode;
        } else {
            self.last_non_split_editor_mode = self.editor_presentation_mode;
            self.editor_presentation_mode = EditorPresentationMode::Split;
        }
    }

    pub fn open_editor_find(&mut self, include_replace: bool) -> bool {
        if self.draft.selected_item_id.is_none() || self.draft.locked {
            return false;
        }
        self.is_search_focused = false;
        self.find_replace.visible = true;
        if include_replace {
            self.find_replace.replace_visible = true;
        }
        self.find_replace.reveal_token = self.find_replace.reveal_token.wrapping_add(1);
        let sync_selection = !self.find_replace.query.is_empty();
        self.refresh_editor_find_matches(sync_selection);
        true
    }

    pub fn close_editor_find(&mut self) {
        self.find_replace.visible = false;
        self.find_replace.replace_visible = false;
        self.find_replace.initial_direction = VimSearchDirection::Forward;
    }

    pub fn update_editor_find_query(&mut self, query: &str) {
        self.find_replace.query = query.to_string();
        self.refresh_editor_find_matches(true);
    }

    pub fn set_editor_find_case_sensitive(&mut self, case_sensitive: bool) {
        self.find_replace.case_sensitive = case_sensitive;
        self.refresh_editor_find_matches(true);
    }

    pub fn refresh_editor_find_matches(&mut self, sync_selection: bool) {
        if self.draft.selected_item_id.is_none()
            || self.draft.locked
            || self.find_replace.query.is_empty()
        {
            self.find_replace.matches.clear();
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return;
        }
        let matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return;
        }
        let direction = if sync_selection {
            self.find_replace.initial_direction
        } else {
            VimSearchDirection::Forward
        };
        let chosen = Self::resolve_active_match_index(
            &self.find_replace.matches,
            self.editor_cursor_offset,
            self.editor_selection_len,
            direction,
        );
        let range = self.find_replace.matches[chosen];
        self.find_replace.active_match_index = Some(chosen);
        self.find_replace.active_match_range = Some(range);
        if sync_selection {
            self.editor_cursor_offset = range.char_start;
            self.editor_selection_len = range.char_end - range.char_start;
        }
    }

    pub fn find_next_editor_match(&mut self) -> bool {
        if self.draft.selected_item_id.is_none()
            || self.draft.locked
            || self.find_replace.query.is_empty()
        {
            self.refresh_editor_find_matches(false);
            return false;
        }
        let matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return false;
        }
        let next_idx = if let Some(active_idx) = self.find_replace.active_match_index
            && active_idx < self.find_replace.matches.len()
            && self.find_replace.matches[active_idx].char_start == self.editor_cursor_offset
            && (self.find_replace.matches[active_idx].char_end
                - self.find_replace.matches[active_idx].char_start)
                == self.editor_selection_len
        {
            (active_idx + 1) % self.find_replace.matches.len()
        } else {
            self.find_replace
                .matches
                .iter()
                .position(|m| m.char_start >= self.editor_cursor_offset)
                .unwrap_or_default()
        };
        let range = self.find_replace.matches[next_idx];
        self.find_replace.active_match_index = Some(next_idx);
        self.find_replace.active_match_range = Some(range);
        self.editor_cursor_offset = range.char_start;
        self.editor_selection_len = range.char_end - range.char_start;
        self.find_replace.reveal_token = self.find_replace.reveal_token.wrapping_add(1);
        true
    }

    pub fn find_prev_editor_match(&mut self) -> bool {
        if self.draft.selected_item_id.is_none()
            || self.draft.locked
            || self.find_replace.query.is_empty()
        {
            self.refresh_editor_find_matches(false);
            return false;
        }
        let matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return false;
        }
        let len = self.find_replace.matches.len();
        let prev_idx = if let Some(active_idx) = self.find_replace.active_match_index
            && active_idx < len
            && self.find_replace.matches[active_idx].char_start == self.editor_cursor_offset
            && (self.find_replace.matches[active_idx].char_end
                - self.find_replace.matches[active_idx].char_start)
                == self.editor_selection_len
        {
            (active_idx + len - 1) % len
        } else if let Some(idx) = self
            .find_replace
            .matches
            .iter()
            .rposition(|m| m.char_start < self.editor_cursor_offset)
        {
            idx
        } else {
            len - 1
        };
        let range = self.find_replace.matches[prev_idx];
        self.find_replace.active_match_index = Some(prev_idx);
        self.find_replace.active_match_range = Some(range);
        self.editor_cursor_offset = range.char_start;
        self.editor_selection_len = range.char_end - range.char_start;
        self.find_replace.reveal_token = self.find_replace.reveal_token.wrapping_add(1);
        true
    }

    pub fn find_editor_match_steps(&mut self, direction: VimSearchDirection, count: u32) -> bool {
        let steps = count.max(1) as usize;
        let first_ok = match direction {
            VimSearchDirection::Forward => self.find_next_editor_match(),
            VimSearchDirection::Backward => self.find_prev_editor_match(),
        };
        if !first_ok {
            return false;
        }
        let len = self.find_replace.matches.len();
        if len > 1 {
            let extra = (steps - 1) % len;
            for _ in 0..extra {
                match direction {
                    VimSearchDirection::Forward => {
                        self.find_next_editor_match();
                    }
                    VimSearchDirection::Backward => {
                        self.find_prev_editor_match();
                    }
                }
            }
        }
        true
    }

    pub fn take_last_replace_edits(&mut self) -> Vec<TextBufferEdit> {
        std::mem::take(&mut self.last_replace_edits)
    }

    pub fn take_last_transform_edits(&mut self) -> Vec<TextBufferEdit> {
        std::mem::take(&mut self.last_transform_edits)
    }

    pub fn apply_text_transform(&mut self, transform: TextBufferTransform) -> bool {
        self.last_transform_edits = transform.edits;
        if !transform.changed {
            return false;
        }
        self.draft.content_draft = transform.content;
        self.editor_cursor_offset = transform.cursor_offset;
        self.editor_selection_len = transform.selection_len;
        if self.find_replace.visible || !self.find_replace.query.is_empty() {
            self.refresh_editor_find_matches(false);
        }
        true
    }

    pub fn replace_current_editor_match(&mut self) -> bool {
        self.last_replace_edits.clear();
        if self.draft.selected_item_id.is_none()
            || self.draft.locked
            || self.find_replace.query.is_empty()
        {
            self.refresh_editor_find_matches(false);
            return false;
        }
        let matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return false;
        }
        let target_idx = if let Some(active_idx) = self.find_replace.active_match_index
            && active_idx < self.find_replace.matches.len()
            && self.find_replace.matches[active_idx].char_start == self.editor_cursor_offset
            && (self.find_replace.matches[active_idx].char_end
                - self.find_replace.matches[active_idx].char_start)
                == self.editor_selection_len
        {
            active_idx
        } else {
            Self::resolve_active_match_index(
                &self.find_replace.matches,
                self.editor_cursor_offset,
                self.editor_selection_len,
                VimSearchDirection::Forward,
            )
        };
        let target = self.find_replace.matches[target_idx];
        self.last_replace_edits.push(TextBufferEdit {
            char_start: target.char_start,
            char_end: target.char_end,
            replacement: self.find_replace.replacement.clone(),
        });
        let mut updated = String::with_capacity(
            self.draft.content_draft.len() + self.find_replace.replacement.len(),
        );
        updated.push_str(&self.draft.content_draft[..target.utf8_start]);
        updated.push_str(&self.find_replace.replacement);
        updated.push_str(&self.draft.content_draft[target.utf8_end..]);
        let post_cursor_char = target.char_start + self.find_replace.replacement.chars().count();
        self.find_replace.reveal_token = self.find_replace.reveal_token.wrapping_add(1);
        self.draft.content_draft = updated;

        let next_matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = next_matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            self.editor_cursor_offset =
                post_cursor_char.min(self.draft.content_draft.chars().count());
            self.editor_selection_len = 0;
        } else {
            let next_idx = self
                .find_replace
                .matches
                .iter()
                .position(|m| m.char_start >= post_cursor_char)
                .unwrap_or(0);
            let next_range = self.find_replace.matches[next_idx];
            self.find_replace.active_match_index = Some(next_idx);
            self.find_replace.active_match_range = Some(next_range);
            self.editor_cursor_offset = next_range.char_start;
            self.editor_selection_len = next_range.char_end - next_range.char_start;
        }
        true
    }

    pub fn replace_all_editor_matches(&mut self) -> usize {
        self.last_replace_edits.clear();
        if self.draft.selected_item_id.is_none()
            || self.draft.locked
            || self.find_replace.query.is_empty()
        {
            self.refresh_editor_find_matches(false);
            return 0;
        }
        let matches = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = matches;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            return 0;
        }
        let replaced_count = self.find_replace.matches.len();
        self.last_replace_edits = self
            .find_replace
            .matches
            .iter()
            .map(|m| TextBufferEdit {
                char_start: m.char_start,
                char_end: m.char_end,
                replacement: self.find_replace.replacement.clone(),
            })
            .collect();
        let mut updated = String::with_capacity(self.draft.content_draft.len());
        let mut cursor_utf8 = 0usize;
        for m in &self.find_replace.matches {
            if m.utf8_start > cursor_utf8 {
                updated.push_str(&self.draft.content_draft[cursor_utf8..m.utf8_start]);
            }
            updated.push_str(&self.find_replace.replacement);
            cursor_utf8 = m.utf8_end;
        }
        if cursor_utf8 < self.draft.content_draft.len() {
            updated.push_str(&self.draft.content_draft[cursor_utf8..]);
        }
        self.find_replace.reveal_token = self.find_replace.reveal_token.wrapping_add(1);
        self.draft.content_draft = updated;

        let remaining = compute_editor_find_matches(
            &self.draft.content_draft,
            &self.find_replace.query,
            self.find_replace.case_sensitive,
        );
        self.find_replace.matches = remaining;
        if self.find_replace.matches.is_empty() {
            self.find_replace.active_match_index = None;
            self.find_replace.active_match_range = None;
            self.editor_cursor_offset = self
                .editor_cursor_offset
                .min(self.draft.content_draft.chars().count());
            self.editor_selection_len = 0;
        } else {
            let first = self.find_replace.matches[0];
            self.find_replace.active_match_index = Some(0);
            self.find_replace.active_match_range = Some(first);
            self.editor_cursor_offset = first.char_start;
            self.editor_selection_len = first.char_end - first.char_start;
        }
        replaced_count
    }

    fn resolve_active_match_index(
        matches: &[EditorMatchRange],
        cursor_char: usize,
        selection_len: usize,
        direction: VimSearchDirection,
    ) -> usize {
        if let Some(exact) = matches.iter().position(|m| {
            m.char_start == cursor_char && (m.char_end - m.char_start) == selection_len
        }) {
            return exact;
        }
        match direction {
            VimSearchDirection::Forward => matches
                .iter()
                .position(|m| m.char_start >= cursor_char)
                .unwrap_or(0),
            VimSearchDirection::Backward => matches
                .iter()
                .rposition(|m| m.char_start <= cursor_char)
                .unwrap_or(matches.len().saturating_sub(1)),
        }
    }

    pub fn resolve_mode(width: f64) -> LayoutMode {
        if width <= 0.0 {
            return LayoutMode::Regular;
        }
        if width < 600.0 {
            LayoutMode::Compact
        } else if width < 960.0 {
            LayoutMode::Medium
        } else {
            LayoutMode::Regular
        }
    }

    pub fn default_visibility(mode: LayoutMode) -> SplitVisibility {
        match mode {
            LayoutMode::Compact => SplitVisibility::All,
            LayoutMode::Medium => SplitVisibility::DoubleColumn,
            LayoutMode::Regular => SplitVisibility::All,
        }
    }
}

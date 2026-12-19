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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBufferEdit {
    pub char_start: usize,
    pub char_end: usize,
    pub replacement: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorFindReplaceState {
    pub visible: bool,
    pub replace_visible: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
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
        }
        if clear_queries {
            self.query.zeroize();
            self.replacement.zeroize();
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
    pub editor_scroll_offset: f64,
    pub editor_cursor_offset: usize,
    pub editor_selection_len: usize,
    pub is_editor_focused: bool,
    pub editor_presentation_mode: EditorPresentationMode,
    pub find_replace: EditorFindReplaceState,
    pub draft: DraftState,
    user_hid_sidebar: bool,
    last_non_split_editor_mode: EditorPresentationMode,
    last_replace_edits: Vec<TextBufferEdit>,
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
            editor_scroll_offset: 0.0,
            editor_cursor_offset: 0,
            editor_selection_len: 0,
            is_editor_focused: false,
            editor_presentation_mode: EditorPresentationMode::LivePreview,
            find_replace: EditorFindReplaceState::default(),
            draft: DraftState::default(),
            user_hid_sidebar: false,
            last_non_split_editor_mode: EditorPresentationMode::LivePreview,
            last_replace_edits: Vec::new(),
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
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.is_inspector_open = !self.is_inspector_open;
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
        let chosen = Self::resolve_active_match_index(
            &self.find_replace.matches,
            self.editor_cursor_offset,
            self.editor_selection_len,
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

    pub fn take_last_replace_edits(&mut self) -> Vec<TextBufferEdit> {
        std::mem::take(&mut self.last_replace_edits)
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
    ) -> usize {
        if let Some(exact) = matches.iter().position(|m| {
            m.char_start == cursor_char && (m.char_end - m.char_start) == selection_len
        }) {
            return exact;
        }
        if let Some(forward) = matches.iter().position(|m| m.char_start >= cursor_char) {
            return forward;
        }
        0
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

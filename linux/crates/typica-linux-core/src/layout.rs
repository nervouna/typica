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
    pub editor_scroll_offset: f64,
    pub editor_cursor_offset: usize,
    pub editor_selection_len: usize,
    pub is_editor_focused: bool,
    pub draft: DraftState,
    user_hid_sidebar: bool,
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
            editor_scroll_offset: 0.0,
            editor_cursor_offset: 0,
            editor_selection_len: 0,
            is_editor_focused: false,
            draft: DraftState::default(),
            user_hid_sidebar: false,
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
